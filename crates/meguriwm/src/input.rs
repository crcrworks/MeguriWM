//! The key tap decides from the keymap alone whether a key is swallowed, and never
//! waits for a binding to run: commands go to the core, Lua functions to the config
//! thread. No key is ever logged.

use crate::{
    config::{
        self,
        keymap::{Action, Dsp, Move, Tap},
    },
    core::{Drag, Inbox},
};
use meguri_core::{
    Command, Direction, Grab, GroupCommand, LayoutCommand, LayoutMsgError, MonitorRef, Point,
    Special, Toggle, UnsupportedLayoutMsg, WindowId, WorkspaceRef,
};
use meguri_sys::{
    input::{self, Button, KeyPress, Modifiers, MouseDrag},
    thread::{Qos, set_current_qos},
};
use objc2_core_foundation::{CFRunLoop, CGPoint};
use std::{
    io::BufRead,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

fn number(button: Button) -> u32 {
    match button {
        Button::Left => 0,
        Button::Right => 1,
    }
}

fn lock(tap: &Mutex<Tap>) -> std::sync::MutexGuard<'_, Tap> {
    tap.lock().unwrap_or_else(|e| e.into_inner())
}

fn run(tap: &mut Tap, fire: &[usize], inbox: &Inbox, to_config: &mpsc::Sender<config::Msg>) {
    let keymap = tap.keymap.clone();
    for &i in fire {
        let send = |msg| {
            let _ = to_config.send(msg);
        };
        match &keymap.binds[i].action {
            Action::Dsp(Dsp::Command(command)) => inbox.command(*command, None),
            Action::Dsp(Dsp::Exec(cmd)) => send(config::Msg::Exec(cmd.clone())),
            Action::Dsp(Dsp::Exit) => send(config::Msg::Exit),
            Action::Dsp(Dsp::Reload) => send(config::Msg::Reload),
            Action::Dsp(Dsp::Submap(_) | Dsp::NoOp | Dsp::Drag(_) | Dsp::Unsupported(_)) => {}
            Action::Lua(index) => send(config::Msg::Fire {
                generation: keymap.generation,
                index: *index,
            }),
        }
        match tap.ran(i) {
            Some(Move::To(name)) => send(config::Msg::Submap(name)),
            Some(Move::Missing(name)) => send(config::Msg::Report(format!(
                "Cannot set submap {name}, submap doesn't exist (wasn't registered!)"
            ))),
            None => {}
        }
    }
}

/// Key bindings act only while `active` is set (an app in scope is frontmost).
/// Otherwise every key passes through, so MeguriWM takes no shortcut away from the
/// other apps (Option + L types @ on some layouts); a key held from before still comes
/// up as it went down. Drags go to the core whatever app is frontmost: the window
/// under the pointer decides.
pub fn spawn_keys(
    inbox: Arc<Inbox>,
    active: Arc<AtomicBool>,
    left_ours: Arc<AtomicBool>,
    follows: Arc<AtomicBool>,
    tap: Arc<Mutex<Tap>>,
    to_config: mpsc::Sender<config::Msg>,
) -> Result<(), String> {
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("meguri-input".into())
        .spawn(move || {
            // The tap delays every key press of the session until it returns.
            set_current_qos(Qos::UserInteractive);
            let keys = inbox.clone();
            let key_tap = tap.clone();
            let handler = Box::new(move |press: KeyPress| {
                let mut tap = lock(&key_tap);
                let decision = tap.key(press, active.load(Ordering::Relaxed));
                if !decision.fire.is_empty() {
                    run(&mut tap, &decision.fire, &keys, &to_config);
                }
                if !decision.swallow
                    && !press.up
                    && !press.repeat
                    && press.modifiers.contains(Modifiers::COMMAND)
                {
                    keys.check_minimized();
                }
                decision.swallow
            });
            let filter_tap = tap.clone();
            let takes = Box::new(move |button: Button, modifiers: Modifiers| {
                lock(&filter_tap).grab(number(button), modifiers).is_some()
            });
            let point = |p: CGPoint| Point { x: p.x, y: p.y };
            let pointer = inbox.clone();
            let moves = Box::new(move |at: CGPoint, under: u32| {
                if follows.load(Ordering::Relaxed) {
                    pointer.pointer(point(at), under);
                }
            });
            let drags = Box::new(move |drag| match drag {
                MouseDrag::Press(button, modifiers, at) => {
                    let grab = lock(&tap).grab(number(button), modifiers);
                    // The keymap may have changed since the tap took the press; the
                    // drag that follows still needs a press.
                    inbox.drag(Drag::Press(grab.unwrap_or(Grab::Move), point(at)));
                }
                MouseDrag::Move(at) => inbox.drag(Drag::Move(point(at))),
                MouseDrag::Release { at, .. } => inbox.drag(Drag::Release(point(at))),
            });
            let installed = input::install_key_tap(handler)
                .and_then(|()| input::install_drag_tap(takes, left_ours, drags));
            // Without it, only focus following the pointer is lost.
            if installed.is_ok()
                && let Err(e) = input::install_move_tap(moves)
            {
                crate::run::warn(format_args!(
                    "no tap for the pointer's moves ({e}); focus does not follow it"
                ));
            }
            let ok = installed.is_ok();
            let _ = ready_tx.send(installed);
            if ok {
                CFRunLoop::run();
            }
        })
        .map_err(|e| format!("spawn input thread: {e}"))?;
    ready_rx
        .recv()
        .map_err(|_| "input thread exited during setup".to_owned())?
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Line {
    Command(Command, Option<WindowId>),
    Drag(Drag),
}

/// The commands of groups, whose window may come first.
const GROUP_VERBS: [&str; 9] = [
    "togglegroup",
    "changegroupactive",
    "movegroupwindow",
    "lockactivegroup",
    "denywindowfromgroup",
    "moveintogroup",
    "moveintoorcreategroup",
    "moveoutofgroup",
    "movewindoworgroup",
];

/// Commands are named as Hyprland's dispatchers; without a window id one acts on the
/// focused window. `resize <x> <y>` is Hyprland's `resize({ x, y, relative = true })`:
/// positive values move the split to the right and down. `drag <left|right> …` does
/// what a binding of that mouse button does: the left one moves, the right one resizes.
/// `layoutmsg [wid] <msg…>` takes its window first, as the message runs to the end
/// of the line and no message starts with a digit.
pub fn parse(line: &str) -> Result<Line, String> {
    let mut words = line.split_whitespace().peekable();
    let verb = words.next().ok_or("empty command")?;
    if verb == "drag" {
        let grab = match words.next() {
            Some("left") => Grab::Move,
            Some("right") => Grab::Resize,
            other => return Err(format!("expected left or right, got {other:?}")),
        };
        let phase = words.next();
        let mut coordinate = || {
            let word = words.next();
            word.and_then(|w| w.parse::<f64>().ok())
                .filter(|v| v.is_finite())
                .ok_or_else(|| format!("expected a coordinate, got {word:?}"))
        };
        let point = Point {
            x: coordinate()?,
            y: coordinate()?,
        };
        let drag = match phase {
            Some("press") => Drag::Press(grab, point),
            Some("move") => Drag::Move(point),
            Some("release") => Drag::Release(point),
            other => return Err(format!("expected press, move or release, got {other:?}")),
        };
        if let Some(extra) = words.next() {
            return Err(format!("unexpected {extra:?}"));
        }
        return Ok(Line::Drag(drag));
    }
    if verb == "layoutmsg" {
        let subject = words.peek().and_then(|w| w.parse().ok()).map(WindowId);
        if subject.is_some() {
            words.next();
        }
        let msg = words.collect::<Vec<_>>().join(" ");
        if msg.is_empty() {
            return Err("expected a layout message".into());
        }
        let cmd = LayoutCommand::parse(&msg).map_err(|e| match e {
            LayoutMsgError::Invalid(e) => e,
            LayoutMsgError::Unsupported(UnsupportedLayoutMsg::WindowSelector) => {
                "window selectors are not supported; give a window id instead".into()
            }
            LayoutMsgError::Unsupported(UnsupportedLayoutMsg::OtherLayout) => {
                "only dwindle and scrolling layout messages are supported".into()
            }
        })?;
        return Ok(Line::Command(Command::Layout(cmd), subject));
    }
    let direction = |word: Option<&str>| match word {
        Some("left") => Ok(Direction::Left),
        Some("right") => Ok(Direction::Right),
        Some("up") => Ok(Direction::Up),
        Some("down") => Ok(Direction::Down),
        other => Err(format!("expected left, right, up or down, got {other:?}")),
    };
    let workspace = |word: Option<&str>| {
        let count = meguri_core::workspace::COUNT;
        let bad = || {
            format!(
                "expected a workspace from 1 to {count}, +N, -N, special or special:<name>, \
                 got {word:?}"
            )
        };
        let w = word.ok_or_else(bad)?;
        if w == Special::DEFAULT {
            return Ok(WorkspaceRef::Special(Special::named(w)));
        }
        if let Some(name) = w.strip_prefix("special:") {
            return match name {
                "" => Err(bad()),
                name => Ok(WorkspaceRef::Special(Special::named(name))),
            };
        }
        if let Some(on) = WorkspaceRef::on_monitor(w) {
            return Ok(on);
        }
        if w.starts_with(['+', '-']) {
            return w
                .parse::<i8>()
                .map(WorkspaceRef::Relative)
                .map_err(|_| bad());
        }
        w.parse::<u8>()
            .ok()
            .filter(|n| (1..=count).contains(n))
            .map(WorkspaceRef::Number)
            .ok_or_else(bad)
    };
    let monitor = |word: Option<&str>| {
        word.and_then(MonitorRef::parse)
            .ok_or_else(|| format!("expected a monitor selector, got {word:?}"))
    };
    let points = |word: Option<&str>| {
        word.and_then(|w| w.parse::<i32>().ok())
            .ok_or_else(|| format!("expected a number of points, got {word:?}"))
    };
    // The group commands take their window first too, as `layoutmsg` does, or last as
    // the others: a number first is the window, unless it is the index of
    // `changegroupactive` alone.
    let window_first = GROUP_VERBS.contains(&verb)
        && words.peek().is_some_and(|w| w.parse::<u32>().is_ok())
        && (verb != "changegroupactive" || words.clone().nth(1).is_some());
    let first = if window_first {
        words.next().and_then(|w| w.parse().ok()).map(WindowId)
    } else {
        None
    };
    let command = match verb {
        "togglegroup" => Command::Group(GroupCommand::Toggle),
        "changegroupactive" => Command::Group(match words.next() {
            Some("f") => GroupCommand::Next,
            Some("b") => GroupCommand::Prev,
            w => GroupCommand::Active(
                w.and_then(|w| w.parse().ok())
                    .ok_or_else(|| format!("expected f, b or an index, got {w:?}"))?,
            ),
        }),
        "movegroupwindow" => {
            let back = words.next_if_eq(&"b").is_some();
            if !back {
                words.next_if_eq(&"f");
            }
            Command::Group(GroupCommand::MoveWindow { forward: !back })
        }
        "lockgroups" | "lockactivegroup" => Command::Group(GroupCommand::Lock {
            all: verb == "lockgroups",
            toggle: group_toggle(&mut words),
        }),
        "denywindowfromgroup" => {
            Command::Group(GroupCommand::DenyFromGroup(group_toggle(&mut words)))
        }
        "moveintogroup" => Command::Group(GroupCommand::MoveInto(direction(words.next())?)),
        "moveintoorcreategroup" => {
            Command::Group(GroupCommand::MoveIntoOrCreate(direction(words.next())?))
        }
        "moveoutofgroup" => {
            let dir = match words.peek() {
                Some(w) if w.parse::<u32>().is_err() => Some(direction(words.next())?),
                _ => None,
            };
            Command::Group(GroupCommand::MoveOut(dir))
        }
        "movewindoworgroup" => Command::Group(GroupCommand::MoveOrGroup(direction(words.next())?)),
        "focus" => Command::Focus(direction(words.next())?),
        "swap" => Command::Swap(direction(words.next())?),
        "float" | "pin" => {
            let action = match words.peek() {
                Some(&"toggle") => Some(Toggle::Toggle),
                Some(&"on") => Some(Toggle::On),
                Some(&"off") => Some(Toggle::Off),
                _ => None,
            };
            if action.is_some() {
                words.next();
            }
            let action = action.unwrap_or(Toggle::Toggle);
            if verb == "pin" {
                Command::Pin(action)
            } else {
                Command::Float(action)
            }
        }
        "workspace" => Command::Workspace(workspace(words.next())?),
        "focusworkspaceoncurrentmonitor" => Command::WorkspaceHere(workspace(words.next())?),
        "focusmonitor" => Command::FocusMonitor(monitor(words.next())?),
        "movewindow" | "movewindowsilent" => match words.next() {
            Some(w) if w.starts_with("mon:") => Command::MoveToMonitor {
                to: monitor(w.strip_prefix("mon:"))?,
                follow: verb == "movewindow",
            },
            w if verb == "movewindow" => Command::Move(direction(w)?),
            w => return Err(format!("expected mon:<monitor>, got {w:?}")),
        },
        "moveworkspacetomonitor" => Command::MoveWorkspace {
            workspace: Some(workspace(words.next())?),
            to: monitor(words.next())?,
        },
        "movecurrentworkspacetomonitor" => Command::MoveWorkspace {
            workspace: None,
            to: monitor(words.next())?,
        },
        "swapactiveworkspaces" => {
            Command::SwapMonitors(monitor(words.next())?, monitor(words.next())?)
        }
        // The first word is the name; a window comes after it.
        "togglespecialworkspace" => {
            Command::ToggleSpecial(Special::named(words.next().unwrap_or(Special::DEFAULT)))
        }
        "movetoworkspace" | "movetoworkspacesilent" => Command::MoveToWorkspace {
            to: workspace(words.next())?,
            follow: verb == "movetoworkspace",
        },
        "resize" => Command::Resize {
            x: points(words.next())?,
            y: points(words.next())?,
        },
        other => {
            return Err(format!(
                "unknown command {other:?}; use focus, swap, float, pin, workspace, \
                 togglespecialworkspace, movetoworkspace, movetoworkspacesilent, resize, \
                 focusmonitor, movewindow, movewindowsilent, focusworkspaceoncurrentmonitor, \
                 moveworkspacetomonitor, movecurrentworkspacetomonitor, swapactiveworkspaces, \
                 togglegroup, changegroupactive, movegroupwindow, lockgroups, lockactivegroup, \
                 denywindowfromgroup, moveintogroup, moveintoorcreategroup, moveoutofgroup, \
                 movewindoworgroup, layoutmsg or drag"
            ));
        }
    };
    let last = if first.is_some() {
        None
    } else {
        words
            .next()
            .map(|w| {
                w.parse()
                    .map(WindowId)
                    .map_err(|_| format!("bad window id {w:?}"))
            })
            .transpose()?
    };
    let subject = first.or(last);
    if let Some(extra) = words.next() {
        return Err(format!("unexpected {extra:?}"));
    }
    Ok(Line::Command(command, subject))
}

/// `on`, `off` or `toggle` (and `lock` / `set`, `unlock` / `unset`) when it is next;
/// `toggle` without.
fn group_toggle(words: &mut std::iter::Peekable<std::str::SplitWhitespace<'_>>) -> Toggle {
    let toggle = match words.peek() {
        Some(&("on" | "lock" | "set")) => Toggle::On,
        Some(&("off" | "unlock" | "unset")) => Toggle::Off,
        Some(&"toggle") => Toggle::Toggle,
        _ => return Toggle::Toggle,
    };
    words.next();
    toggle
}

pub fn spawn_stdin(inbox: Arc<Inbox>) -> std::io::Result<()> {
    thread::Builder::new()
        .name("meguri-commands".into())
        .spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                if line.trim().is_empty() {
                    continue;
                }
                match parse(&line) {
                    Ok(Line::Command(command, subject)) => inbox.command(command, subject),
                    Ok(Line::Drag(drag)) => inbox.drag(drag),
                    Err(e) => eprintln!("meguriwm: command: {e}"),
                }
            }
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_commands_take_hyprland_s_names() {
        let command = |c, w: Option<u32>| Ok(Line::Command(c, w.map(WindowId)));
        assert_eq!(
            parse("focusmonitor r"),
            command(
                Command::FocusMonitor(MonitorRef::Direction(Direction::Right)),
                None
            )
        );
        assert_eq!(
            parse("movewindow down 4"),
            command(Command::Move(Direction::Down), Some(4))
        );
        assert_eq!(
            parse("movewindowsilent mon:+1"),
            command(
                Command::MoveToMonitor {
                    to: MonitorRef::Relative(1),
                    follow: false
                },
                None
            )
        );
        assert!(parse("movewindowsilent down").is_err());
        assert_eq!(
            parse("focusworkspaceoncurrentmonitor 3"),
            command(Command::WorkspaceHere(WorkspaceRef::Number(3)), None)
        );
        assert_eq!(
            parse("moveworkspacetomonitor 2 1"),
            command(
                Command::MoveWorkspace {
                    workspace: Some(WorkspaceRef::Number(2)),
                    to: MonitorRef::Index(1)
                },
                None
            )
        );
        assert_eq!(
            parse("movecurrentworkspacetomonitor l"),
            command(
                Command::MoveWorkspace {
                    workspace: None,
                    to: MonitorRef::Direction(Direction::Left)
                },
                None
            )
        );
        assert_eq!(
            parse("swapactiveworkspaces current u"),
            command(
                Command::SwapMonitors(MonitorRef::Current, MonitorRef::Direction(Direction::Up)),
                None
            )
        );
        assert!(parse("focusmonitor").is_err());
    }

    #[test]
    fn layout_messages_take_a_window_first() {
        use meguri_core::{
            DwindleCommand as D, FiniteF64, ScrollMoveArg, ScrollingCommand as S, SplitRatioArg,
            layout::{ColResizeArg, ScrollFocusArg},
        };
        let layout = |c, w: Option<u32>| Ok(Line::Command(Command::Layout(c), w.map(WindowId)));
        let ratio = |v: f64, exact| {
            LayoutCommand::Dwindle(D::SplitRatio {
                value: SplitRatioArg::new(v).unwrap(),
                exact,
            })
        };
        let f = |v: f64| FiniteF64::new(v).unwrap();
        for (line, cmd, wid) in [
            (
                "layoutmsg togglesplit",
                LayoutCommand::Dwindle(D::ToggleSplit),
                None,
            ),
            (
                "layoutmsg 42 togglesplit",
                LayoutCommand::Dwindle(D::ToggleSplit),
                Some(42),
            ),
            (
                "layoutmsg swapsplit",
                LayoutCommand::Dwindle(D::SwapSplit),
                None,
            ),
            (
                "layoutmsg 7 swapsplit",
                LayoutCommand::Dwindle(D::SwapSplit),
                Some(7),
            ),
            (
                "layoutmsg rotatesplit 90",
                LayoutCommand::Dwindle(D::RotateSplit(1)),
                None,
            ),
            (
                "layoutmsg 3 rotatesplit 90",
                LayoutCommand::Dwindle(D::RotateSplit(1)),
                Some(3),
            ),
            ("layoutmsg splitratio +0.2", ratio(0.2, false), None),
            ("layoutmsg 5 splitratio -0.1", ratio(-0.1, false), Some(5)),
            ("layoutmsg  splitratio  1.5  exact ", ratio(1.5, true), None),
            (
                "layoutmsg 9 splitratio 1.5 exact",
                ratio(1.5, true),
                Some(9),
            ),
            (
                "layoutmsg preselect d",
                LayoutCommand::Dwindle(D::Preselect(Some(Direction::Down))),
                None,
            ),
            (
                "layoutmsg 1 preselect l",
                LayoutCommand::Dwindle(D::Preselect(Some(Direction::Left))),
                Some(1),
            ),
            (
                "layoutmsg movetoroot active unstable",
                LayoutCommand::Dwindle(D::MoveToRoot { unstable: true }),
                None,
            ),
            (
                "layoutmsg 8 movetoroot",
                LayoutCommand::Dwindle(D::MoveToRoot { unstable: false }),
                Some(8),
            ),
            (
                "layoutmsg move +col",
                LayoutCommand::Scrolling(S::Move(ScrollMoveArg::NextCol)),
                None,
            ),
            (
                "layoutmsg 12 move -200",
                LayoutCommand::Scrolling(S::Move(ScrollMoveArg::DeltaPx(f(-200.0)))),
                Some(12),
            ),
            (
                "layoutmsg move 0.5w",
                LayoutCommand::Scrolling(S::Move(ScrollMoveArg::DeltaRatio(f(0.5)))),
                None,
            ),
            (
                "layoutmsg focus last",
                LayoutCommand::Scrolling(S::Focus(ScrollFocusArg::Last)),
                None,
            ),
            (
                "layoutmsg 6 colresize all 0.5",
                LayoutCommand::Scrolling(S::ColResize {
                    arg: ColResizeArg::ExactRatio(f(0.5)),
                    all: true,
                }),
                Some(6),
            ),
            (
                "layoutmsg swapcol r",
                LayoutCommand::Scrolling(S::SwapCol(true)),
                None,
            ),
            (
                "layoutmsg inhibit_scroll off",
                LayoutCommand::Scrolling(S::InhibitScroll(meguri_core::Toggle::Off)),
                None,
            ),
        ] {
            assert_eq!(parse(line), layout(cmd, wid), "{line:?}");
        }
        for bad in [
            "layoutmsg",
            "layoutmsg 42",
            "layoutmsg nope",
            "layoutmsg 42 nope",
            "layoutmsg preselect",
            "layoutmsg rotatesplit abc",
            "layoutmsg splitratio",
            "layoutmsg splitratio exact 1.2",
            "layoutmsg -1 togglesplit",
            "layoutmsg swapwithmaster",
            "layoutmsg mfact 0.6",
            "layoutmsg movetoroot class:foo",
            "layoutmsg movetoroot unstable",
            "layoutmsg move",
            "layoutmsg move +row",
            "layoutmsg focus col 0",
            "layoutmsg fit nowhere",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn command_lines_parse_with_and_without_a_window() {
        assert_eq!(
            parse("swap left 42"),
            Ok(Line::Command(
                Command::Swap(Direction::Left),
                Some(WindowId(42))
            ))
        );
        assert_eq!(
            parse(" focus  up "),
            Ok(Line::Command(Command::Focus(Direction::Up), None))
        );
        assert_eq!(
            parse("float"),
            Ok(Line::Command(Command::Float(Toggle::Toggle), None))
        );
        assert_eq!(
            parse("float on 7"),
            Ok(Line::Command(Command::Float(Toggle::On), Some(WindowId(7))))
        );
        assert_eq!(
            parse("pin off 7"),
            Ok(Line::Command(Command::Pin(Toggle::Off), Some(WindowId(7))))
        );
        assert_eq!(
            parse("pin"),
            Ok(Line::Command(Command::Pin(Toggle::Toggle), None))
        );
        assert_eq!(
            parse("float 7"),
            Ok(Line::Command(
                Command::Float(Toggle::Toggle),
                Some(WindowId(7))
            ))
        );
        assert_eq!(
            parse("workspace 10"),
            Ok(Line::Command(
                Command::Workspace(WorkspaceRef::Number(10)),
                None
            ))
        );
        assert_eq!(
            parse("workspace -1"),
            Ok(Line::Command(
                Command::Workspace(WorkspaceRef::Relative(-1)),
                None
            ))
        );
        assert_eq!(
            parse("workspace r~3"),
            Ok(Line::Command(
                Command::Workspace(WorkspaceRef::OnMonitorAt(3)),
                None
            ))
        );
        assert_eq!(
            parse("movetoworkspacesilent r-2 42"),
            Ok(Line::Command(
                Command::MoveToWorkspace {
                    to: WorkspaceRef::OnMonitor(-2),
                    follow: false
                },
                Some(WindowId(42))
            ))
        );
        assert_eq!(
            parse("movetoworkspace 2 42"),
            Ok(Line::Command(
                Command::MoveToWorkspace {
                    to: WorkspaceRef::Number(2),
                    follow: true
                },
                Some(WindowId(42))
            ))
        );
        assert_eq!(
            parse("movetoworkspacesilent +2"),
            Ok(Line::Command(
                Command::MoveToWorkspace {
                    to: WorkspaceRef::Relative(2),
                    follow: false
                },
                None
            ))
        );
        let magic = Special::named("magic");
        assert_eq!(
            parse("workspace special:magic"),
            Ok(Line::Command(
                Command::Workspace(WorkspaceRef::Special(magic)),
                None
            ))
        );
        assert_eq!(
            parse("movetoworkspacesilent special 42"),
            Ok(Line::Command(
                Command::MoveToWorkspace {
                    to: WorkspaceRef::Special(Special::named("special")),
                    follow: false
                },
                Some(WindowId(42))
            ))
        );
        assert_eq!(
            parse("togglespecialworkspace"),
            Ok(Line::Command(
                Command::ToggleSpecial(Special::named("special")),
                None
            ))
        );
        assert_eq!(
            parse("togglespecialworkspace 42"),
            Ok(Line::Command(
                Command::ToggleSpecial(Special::named("42")),
                None
            ))
        );
        assert_eq!(
            parse("togglespecialworkspace magic 42"),
            Ok(Line::Command(
                Command::ToggleSpecial(magic),
                Some(WindowId(42))
            ))
        );
        assert_eq!(
            parse("resize 50 0"),
            Ok(Line::Command(Command::Resize { x: 50, y: 0 }, None))
        );
        assert_eq!(
            parse("resize -50 -20 42"),
            Ok(Line::Command(
                Command::Resize { x: -50, y: -20 },
                Some(WindowId(42))
            ))
        );
        assert_eq!(
            parse("drag right press 10.5 -20"),
            Ok(Line::Drag(Drag::Press(
                Grab::Resize,
                Point { x: 10.5, y: -20.0 }
            )))
        );
        assert_eq!(
            parse("drag left press 1 2"),
            Ok(Line::Drag(Drag::Press(
                Grab::Move,
                Point { x: 1.0, y: 2.0 }
            )))
        );
        assert_eq!(
            parse("drag left release 3 4"),
            Ok(Line::Drag(Drag::Release(Point { x: 3.0, y: 4.0 })))
        );
        for bad in [
            "",
            "swap",
            "swap sideways",
            "float x",
            "jump left",
            "float 1 2",
            "workspace",
            "workspace 0",
            "workspace 11",
            "workspace e+1",
            "workspace special:",
            "togglespecialworkspace magic x",
            "togglespecialworkspace magic 1 2",
            "movetoworkspace x",
            "resize",
            "resize 50",
            "resize big 0",
            "resize 1.5 0",
            "resize 50 0 42 1",
            "drag",
            "drag press 1 2",
            "drag middle press 1 2",
            "drag left hold 1 2",
            "drag left press 1",
            "drag right move x 2",
            "drag right release 1 2 3",
            "drag left press nan 2",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn group_commands_take_their_window_first_or_last() {
        use GroupCommand as G;
        let line = |g, w: Option<u32>| Ok(Line::Command(Command::Group(g), w.map(WindowId)));
        for (text, expected) in [
            ("togglegroup", line(G::Toggle, None)),
            ("togglegroup 42", line(G::Toggle, Some(42))),
            ("changegroupactive f", line(G::Next, None)),
            ("changegroupactive 42 b", line(G::Prev, Some(42))),
            ("changegroupactive b 42", line(G::Prev, Some(42))),
            ("changegroupactive 3", line(G::Active(3), None)),
            ("changegroupactive 42 3", line(G::Active(3), Some(42))),
            (
                "movegroupwindow",
                line(G::MoveWindow { forward: true }, None),
            ),
            (
                "movegroupwindow b",
                line(G::MoveWindow { forward: false }, None),
            ),
            (
                "movegroupwindow 42 f",
                line(G::MoveWindow { forward: true }, Some(42)),
            ),
            (
                "movegroupwindow 42",
                line(G::MoveWindow { forward: true }, Some(42)),
            ),
            (
                "lockgroups",
                line(
                    G::Lock {
                        all: true,
                        toggle: Toggle::Toggle,
                    },
                    None,
                ),
            ),
            (
                "lockgroups on",
                line(
                    G::Lock {
                        all: true,
                        toggle: Toggle::On,
                    },
                    None,
                ),
            ),
            (
                "lockactivegroup 42 off",
                line(
                    G::Lock {
                        all: false,
                        toggle: Toggle::Off,
                    },
                    Some(42),
                ),
            ),
            (
                "lockactivegroup toggle",
                line(
                    G::Lock {
                        all: false,
                        toggle: Toggle::Toggle,
                    },
                    None,
                ),
            ),
            (
                "denywindowfromgroup on",
                line(G::DenyFromGroup(Toggle::On), None),
            ),
            (
                "denywindowfromgroup 42",
                line(G::DenyFromGroup(Toggle::Toggle), Some(42)),
            ),
            (
                "moveintogroup left",
                line(G::MoveInto(Direction::Left), None),
            ),
            (
                "moveintogroup 42 up",
                line(G::MoveInto(Direction::Up), Some(42)),
            ),
            (
                "moveintoorcreategroup right 42",
                line(G::MoveIntoOrCreate(Direction::Right), Some(42)),
            ),
            ("moveoutofgroup", line(G::MoveOut(None), None)),
            ("moveoutofgroup 42", line(G::MoveOut(None), Some(42))),
            (
                "moveoutofgroup 42 down",
                line(G::MoveOut(Some(Direction::Down)), Some(42)),
            ),
            (
                "moveoutofgroup down",
                line(G::MoveOut(Some(Direction::Down)), None),
            ),
            (
                "movewindoworgroup down",
                line(G::MoveOrGroup(Direction::Down), None),
            ),
        ] {
            assert_eq!(parse(text), expected, "{text}");
        }
        for text in [
            "changegroupactive",
            "changegroupactive x",
            "moveintogroup",
            "moveintogroup 42",
            "moveoutofgroup sideways",
            "movewindoworgroup up down",
            "togglegroup 42 43",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }
}
