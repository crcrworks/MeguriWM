//! Commands from the keyboard (fixed bindings, until configuration exists) and from a
//! line-based input on stdin for tests and scripts.
//!
//! The key tap only matches the bound combinations, and only while an app in scope
//! is frontmost; every other key passes through untouched, and no key is ever
//! logged.

use crate::core::Inbox;
use meguri_core::{Command, Direction, WindowId};
use meguri_sys::{
    input::{self, KeyPress, Modifiers},
    thread::{Qos, set_current_qos},
};
use objc2_core_foundation::CFRunLoop;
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
}

const OPTION: Modifiers = Modifiers::OPTION;
const OPTION_SHIFT: Modifiers = Modifiers::OPTION.with(Modifiers::SHIFT);

/// The built-in bindings: Option + h/j/k/l moves focus, Option + Shift + h/j/k/l
/// swaps, Option + Shift + Space toggles floating.
pub const BINDINGS: [(&str, Modifiers, u16, Command); 9] = [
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
];

/// The command bound to a key press. Modifiers must match exactly, so Option + Cmd +
/// h is not Option + h.
pub fn binding(press: KeyPress) -> Option<Command> {
    BINDINGS
        .iter()
        .find(|(_, m, k, _)| *m == press.modifiers && *k == press.keycode)
        .map(|(_, _, _, c)| *c)
}

/// Starts the key tap on its own thread. While `active` is set (an app in scope is
/// frontmost, kept by the core), bound keys are swallowed and run their command;
/// holding one down does not repeat it. Otherwise every key passes through, so
/// MeguriWM takes no shortcut away from the other apps (Option + L types @ on some
/// layouts).
pub fn spawn_keys(inbox: Arc<Inbox>, active: Arc<AtomicBool>) -> Result<(), String> {
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("meguri-input".into())
        .spawn(move || {
            // The tap delays every key press of the session until it returns.
            set_current_qos(Qos::UserInteractive);
            let handler = Box::new(move |press: KeyPress| match binding(press) {
                Some(command) if active.load(Ordering::Relaxed) => {
                    if !press.repeat {
                        inbox.command(command, None);
                    }
                    true
                }
                _ => false,
            });
            let installed = input::install_key_tap(handler);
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

/// Parses `focus|swap <left|right|up|down> [window]` or `float [window]`. Without a
/// window id the command acts on the focused window.
pub fn parse(line: &str) -> Result<(Command, Option<WindowId>), String> {
    let mut words = line.split_whitespace();
    let verb = words.next().ok_or("empty command")?;
    let direction = |word: Option<&str>| match word {
        Some("left") => Ok(Direction::Left),
        Some("right") => Ok(Direction::Right),
        Some("up") => Ok(Direction::Up),
        Some("down") => Ok(Direction::Down),
        other => Err(format!("expected left, right, up or down, got {other:?}")),
    };
    let command = match verb {
        "focus" => Command::Focus(direction(words.next())?),
        "swap" => Command::Swap(direction(words.next())?),
        "float" => Command::ToggleFloat,
        other => {
            return Err(format!(
                "unknown command {other:?}; use focus, swap or float"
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
    Ok((command, subject))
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
                    Ok((command, subject)) => inbox.command(command, subject),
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
    }

    #[test]
    fn command_lines_parse_with_and_without_a_window() {
        assert_eq!(
            parse("swap left 42"),
            Ok((Command::Swap(Direction::Left), Some(WindowId(42))))
        );
        assert_eq!(
            parse(" focus  up "),
            Ok((Command::Focus(Direction::Up), None))
        );
        assert_eq!(parse("float"), Ok((Command::ToggleFloat, None)));
        for bad in [
            "",
            "swap",
            "swap sideways",
            "float x",
            "jump left",
            "float 1 2",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }
}
