//! Commands from the keyboard and the mouse (fixed bindings, until configuration
//! exists) and from a line-based input on stdin for tests and scripts.
//!
//! The key tap only matches the bound combinations, and only while an app in scope
//! is frontmost; every other key passes through untouched, and no key is ever
//! logged. The mouse tap takes drags with Option held ([`DRAG_MODIFIERS`]): of the
//! left button to move a window, of the right one to resize it. It gives a plain
//! click back to the app.

use crate::core::{Drag, Inbox};
use meguri_core::{Command, Direction, Grab, Point, WindowId};
use meguri_sys::{
    input::{self, Button, KeyPress, Modifiers, MouseDrag},
    thread::{Qos, set_current_qos},
};
use objc2_core_foundation::{CFRunLoop, CGPoint};
use std::{
    io::BufRead,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

/// Virtual key codes of the bound keys (ANSI positions, whatever the layout).
mod key {
    pub const H: u16 = 0x04;
    pub const J: u16 = 0x26;
    pub const K: u16 = 0x28;
    pub const L: u16 = 0x25;
    pub const SPACE: u16 = 0x31;
    pub const MINUS: u16 = 0x1b;
    pub const EQUAL: u16 = 0x18;
    /// 1 to 9, then 0.
    pub const DIGITS: [u16; 10] = [0x12, 0x13, 0x14, 0x15, 0x17, 0x16, 0x1a, 0x1c, 0x19, 0x1d];
}

const OPTION: Modifiers = Modifiers::OPTION;
const OPTION_SHIFT: Modifiers = Modifiers::OPTION.with(Modifiers::SHIFT);

/// Points Option + = grows the focused window by, and Option + - shrinks it.
const RESIZE_STEP: i32 = 150;

/// Held with the left mouse button, a drag moves the window under the pointer, and
/// with the right one resizes it (Hyprland's `bindm = SUPER, mouse:272,
/// movewindow` and `bindm = SUPER, mouse:273, resizewindow`).
pub const DRAG_MODIFIERS: Modifiers = OPTION;

/// What a drag with `button` does.
pub fn grab(button: Button) -> Grab {
    match button {
        Button::Left => Grab::Move,
        Button::Right => Grab::Resize,
    }
}

/// The built-in bindings: Option + h/j/k/l moves focus, Option + Shift + h/j/k/l
/// swaps, Option + Shift + Space toggles floating, Option + - and = shrink and grow
/// the window. The digits are bound as well ([`workspace_binding`]).
pub const BINDINGS: [(&str, Modifiers, u16, Command); 11] = [
    ("alt-h", OPTION, key::H, Command::Focus(Direction::Left)),
    ("alt-j", OPTION, key::J, Command::Focus(Direction::Down)),
    ("alt-k", OPTION, key::K, Command::Focus(Direction::Up)),
    ("alt-l", OPTION, key::L, Command::Focus(Direction::Right)),
    (
        "alt-shift-h",
        OPTION_SHIFT,
        key::H,
        Command::Swap(Direction::Left),
    ),
    (
        "alt-shift-j",
        OPTION_SHIFT,
        key::J,
        Command::Swap(Direction::Down),
    ),
    (
        "alt-shift-k",
        OPTION_SHIFT,
        key::K,
        Command::Swap(Direction::Up),
    ),
    (
        "alt-shift-l",
        OPTION_SHIFT,
        key::L,
        Command::Swap(Direction::Right),
    ),
    (
        "alt-shift-space",
        OPTION_SHIFT,
        key::SPACE,
        Command::ToggleFloat,
    ),
    (
        "alt-minus",
        OPTION,
        key::MINUS,
        Command::Resize(-RESIZE_STEP),
    ),
    (
        "alt-equal",
        OPTION,
        key::EQUAL,
        Command::Resize(RESIZE_STEP),
    ),
];

/// The command bound to a key press. Modifiers must match exactly, so Option + Cmd +
/// h is not Option + h.
pub fn binding(press: KeyPress) -> Option<Command> {
    BINDINGS
        .iter()
        .find(|(_, m, k, _)| *m == press.modifiers && *k == press.keycode)
        .map(|(_, _, _, c)| *c)
        .or_else(|| workspace_binding(press))
}

/// As Hyprland binds them: Option + 1 to 9 and 0 shows workspace 1 to 10, and with
/// Shift moves the focused window there (and shows it).
pub fn workspace_binding(press: KeyPress) -> Option<Command> {
    let n = key::DIGITS.iter().position(|&k| k == press.keycode)? as u8 + 1;
    match press.modifiers {
        OPTION => Some(Command::Workspace(n)),
        OPTION_SHIFT => Some(Command::MoveToWorkspace(n)),
        _ => None,
    }
}

/// Whether holding the key down runs the command again with every repeat, as a
/// Hyprland `binde` binding: only resizing does.
pub fn repeats(command: Command) -> bool {
    matches!(command, Command::Resize(_))
}

/// Starts the key and mouse taps on their own thread. While `active` is set (an app
/// in scope is frontmost, kept by the core), bound keys are swallowed and run their
/// command; holding one down repeats only the commands that [`repeats`]. Otherwise
/// every key passes through, so MeguriWM takes no shortcut away from the other apps
/// (Option + L types @ on some layouts). Drags with [`DRAG_MODIFIERS`] go to the
/// core whatever app is frontmost: the window under the pointer decides.
/// `left_ours` is set while the left button is down for a drag of the tap's
/// ([`input::install_drag_tap`]).
pub fn spawn_keys(
    inbox: Arc<Inbox>,
    active: Arc<AtomicBool>,
    left_ours: Arc<AtomicBool>,
) -> Result<(), String> {
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("meguri-input".into())
        .spawn(move || {
            // The tap delays every key press of the session until it returns.
            set_current_qos(Qos::UserInteractive);
            let keys = inbox.clone();
            let handler = Box::new(move |press: KeyPress| match binding(press) {
                Some(command) if active.load(Ordering::Relaxed) => {
                    if !press.repeat || repeats(command) {
                        keys.command(command, None);
                    }
                    true
                }
                _ => false,
            });
            let point = |p: CGPoint| Point { x: p.x, y: p.y };
            let drags = Box::new(move |drag| {
                inbox.drag(match drag {
                    MouseDrag::Press(button, at) => Drag::Press(grab(button), point(at)),
                    MouseDrag::Move(at) => Drag::Move(point(at)),
                    MouseDrag::Release { at, .. } => Drag::Release(point(at)),
                });
            });
            let installed = input::install_key_tap(handler)
                .and_then(|()| input::install_drag_tap(DRAG_MODIFIERS, left_ours, drags));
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

/// Parses `focus|swap <left|right|up|down> [window]`, `float [window]`,
/// `workspace <1-10> [window]`, `movetoworkspace <1-10> [window]`,
/// `resize <points> [window]` (negative points shrink), or
/// `drag <left|right> <press|move|release> <x> <y>` (as Option + that mouse button
/// does at that point: the left one moves, the right one resizes). Without a window
/// id the command acts on the focused window (a workspace is shown on its Space).
pub fn parse(line: &str) -> Result<Line, String> {
    let mut words = line.split_whitespace();
    let verb = words.next().ok_or("empty command")?;
    if verb == "drag" {
        let button = match words.next() {
            Some("left") => Button::Left,
            Some("right") => Button::Right,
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
            Some("press") => Drag::Press(grab(button), point),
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
    let number = |word: Option<&str>| {
        word.and_then(|w| w.parse::<u8>().ok())
            .filter(|n| (1..=meguri_core::workspace::COUNT).contains(n))
            .ok_or_else(|| {
                format!(
                    "expected a workspace from 1 to {}, got {word:?}",
                    meguri_core::workspace::COUNT
                )
            })
    };
    let command = match verb {
        "focus" => Command::Focus(direction(words.next())?),
        "swap" => Command::Swap(direction(words.next())?),
        "float" => Command::ToggleFloat,
        "workspace" => Command::Workspace(number(words.next())?),
        "movetoworkspace" => Command::MoveToWorkspace(number(words.next())?),
        "resize" => {
            let word = words.next();
            Command::Resize(
                word.and_then(|w| w.parse().ok())
                    .ok_or_else(|| format!("expected a number of points, got {word:?}"))?,
            )
        }
        other => {
            return Err(format!(
                "unknown command {other:?}; use focus, swap, float, workspace, movetoworkspace, resize or drag"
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

    fn press(keycode: u16, modifiers: Modifiers) -> KeyPress {
        KeyPress {
            keycode,
            modifiers,
            repeat: false,
        }
    }

    #[test]
    fn bindings_need_exact_modifiers() {
        assert_eq!(
            binding(press(key::H, OPTION)),
            Some(Command::Focus(Direction::Left))
        );
        assert_eq!(
            binding(press(key::L, OPTION_SHIFT)),
            Some(Command::Swap(Direction::Right))
        );
        assert_eq!(
            binding(press(key::SPACE, OPTION_SHIFT)),
            Some(Command::ToggleFloat)
        );
        assert_eq!(binding(press(key::H, Modifiers::default())), None);
        assert_eq!(
            binding(press(key::H, OPTION.with(Modifiers::COMMAND))),
            None
        );
        assert_eq!(binding(press(key::SPACE, OPTION)), None);
        assert_eq!(
            binding(press(key::EQUAL, OPTION)),
            Some(Command::Resize(RESIZE_STEP))
        );
        assert_eq!(
            binding(press(key::MINUS, OPTION)),
            Some(Command::Resize(-RESIZE_STEP))
        );
        assert_eq!(binding(press(key::EQUAL, OPTION_SHIFT)), None);
    }

    #[test]
    fn only_resizing_repeats_while_the_key_is_held() {
        assert!(repeats(Command::Resize(RESIZE_STEP)));
        for (_, _, _, command) in BINDINGS {
            if !matches!(command, Command::Resize(_)) {
                assert!(!repeats(command), "{command:?}");
            }
        }
        assert!(!repeats(Command::Workspace(1)));
    }

    #[test]
    fn digits_show_and_move_to_workspaces_one_to_ten() {
        assert_eq!(binding(press(0x12, OPTION)), Some(Command::Workspace(1)));
        assert_eq!(binding(press(0x19, OPTION)), Some(Command::Workspace(9)));
        assert_eq!(binding(press(0x1d, OPTION)), Some(Command::Workspace(10)));
        assert_eq!(
            binding(press(0x13, OPTION_SHIFT)),
            Some(Command::MoveToWorkspace(2))
        );
        assert_eq!(binding(press(0x12, Modifiers::default())), None);
        assert_eq!(binding(press(0x12, OPTION.with(Modifiers::COMMAND))), None);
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
            Ok(Line::Command(Command::ToggleFloat, None))
        );
        assert_eq!(
            parse("workspace 10"),
            Ok(Line::Command(Command::Workspace(10), None))
        );
        assert_eq!(
            parse("movetoworkspace 2 42"),
            Ok(Line::Command(
                Command::MoveToWorkspace(2),
                Some(WindowId(42))
            ))
        );
        assert_eq!(
            parse("resize 50"),
            Ok(Line::Command(Command::Resize(50), None))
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
        assert_eq!(
            parse("resize -50 42"),
            Ok(Line::Command(Command::Resize(-50), Some(WindowId(42))))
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
            "movetoworkspace x",
            "resize",
            "resize big",
            "resize 1.5",
            "resize 50 42 1",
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
