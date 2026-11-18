//! Commands from the keyboard and the mouse, as the config binds them
//! ([`crate::config`]), and from a line-based input on stdin for tests and scripts.
//!
//! The key tap matches key events against the config's keymap, and only while an
//! app in scope is frontmost; every other key passes through untouched, and no key
//! is ever logged. It decides from the keymap alone whether a key is swallowed, and
//! never waits for a binding to run: commands go to the core, Lua functions to the
//! config thread. The mouse tap takes the presses that a binding of
//! `window.drag()` (move) or `window.resize()` takes, and gives a plain click back
//! to the app. A third tap only listens to the pointer's moves, for focusing the
//! window under it (`input.follow_mouse`).

use crate::{
    config::{
        self,
        keymap::{Action, Dsp, Move, Tap},
    },
    core::{Drag, Inbox},
};
use meguri_core::{
    Command, Direction, Grab, MonitorRef, Point, Special, Toggle, WindowId, WorkspaceRef,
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

/// The `CGMouseButton` number of a button (`mouse:N` in the config).
fn number(button: Button) -> u32 {
    match button {
        Button::Left => 0,
        Button::Right => 1,
    }
}

fn lock(tap: &Mutex<Tap>) -> std::sync::MutexGuard<'_, Tap> {
    tap.lock().unwrap_or_else(|e| e.into_inner())
}

/// Runs the bindings a key event set off and moves to the submap they lead to.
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

/// Starts the key and mouse taps on their own thread. While `active` is set (an app
/// in scope is frontmost, kept by the core), key bindings act and swallow their keys
/// unless they are `non_consuming`. Otherwise every key passes through, so MeguriWM
/// takes no shortcut away from the other apps (Option + L types @ on some layouts);
/// a key held from before still comes up as it went down. Drags go to the core
/// whatever app is frontmost: the window under the pointer decides. `left_ours` is
/// set while the left button is down for a drag of the tap's
/// ([`input::install_drag_tap`]). The pointer's moves go to the core while
/// `follows` is set (the config lets moving the pointer focus).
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

/// A line of the command input.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Line {
    /// A command for this window, or for the focused one.
    Command(Command, Option<WindowId>),
    Drag(Drag),
}

/// Parses `focus|swap <left|right|up|down> [window]`, `float [toggle|on|off]
/// [window]`, `pin [toggle|on|off] [window]`, `workspace <ws> [window]`,
/// `movetoworkspace <ws> [window]` (and `movetoworkspacesilent`, which stays), where
/// `<ws>` is 1-10, +N, -N, `special` or `special:<name>`, `togglespecialworkspace
/// [name] [window]` (a name alone is the name), `resize <x> <y> [window]`
/// (as Hyprland's `resize({ x, y, relative = true })`: positive values move the
/// split to the right and down), or `drag <left|right> <press|move|release> <x> <y>`
/// (as a binding of that mouse button does at that point: the left one moves, the
/// right one resizes). Without a window id the command acts on the focused window.
///
/// For displays, as Hyprland's dispatchers: `focusmonitor <mon>`, `movewindow
/// <left|right|up|down|mon:<mon>> [window]` (`movewindowsilent mon:<mon>` leaves the
/// focus), `focusworkspaceoncurrentmonitor <ws>`, `moveworkspacetomonitor <ws>
/// <mon>`, `movecurrentworkspacetomonitor <mon>` and `swapactiveworkspaces <mon>
/// <mon>`, where `<mon>` is a monitor selector without spaces
/// ([`MonitorRef::parse`]: `current`, `l`, `r`, `u`, `d`, `+N`, `-N`, an index, a
/// UUID, or `desc:<start of the name>`).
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
    let command = match verb {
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
                 moveworkspacetomonitor, movecurrentworkspacetomonitor, swapactiveworkspaces \
                 or drag"
            ));
        }
    };
    let subject = words
        .next()
        .map(|w| {
            w.parse()
                .map(WindowId)
                .map_err(|_| format!("bad window id {w:?}"))
        })
        .transpose()?;
    if let Some(extra) = words.next() {
        return Err(format!("unexpected {extra:?}"));
    }
    Ok(Line::Command(command, subject))
}

/// Reads commands from stdin, one per line, until it closes.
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
        // A name alone is a name, even a number; a window comes after it.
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
}
