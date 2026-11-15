//! Key strings of `hl.bind`, as Hyprland's grammar (`"SUPER + SHIFT + h"`) with
//! macOS names: keys are the virtual key codes of HIToolbox's `Events.h` without
//! `kVK_ANSI_` or `kVK_` (case-insensitive, matched by physical position),
//! `code:N` is a virtual key code and `mouse:N` a `CGMouseButton` (0 is the left
//! button). `SUPER` is Option unless `meguriwm.super` makes it Command.

use meguri_sys::input::Modifiers;

/// Every virtual key code but the modifier keys, by name (`Events.h` of the macOS
/// SDK).
pub static KEYS: &[(&str, u16)] = &[
    ("A", 0x00),
    ("S", 0x01),
    ("D", 0x02),
    ("F", 0x03),
    ("H", 0x04),
    ("G", 0x05),
    ("Z", 0x06),
    ("X", 0x07),
    ("C", 0x08),
    ("V", 0x09),
    ("ISO_Section", 0x0a),
    ("B", 0x0b),
    ("Q", 0x0c),
    ("W", 0x0d),
    ("E", 0x0e),
    ("R", 0x0f),
    ("Y", 0x10),
    ("T", 0x11),
    ("1", 0x12),
    ("2", 0x13),
    ("3", 0x14),
    ("4", 0x15),
    ("6", 0x16),
    ("5", 0x17),
    ("Equal", 0x18),
    ("9", 0x19),
    ("7", 0x1a),
    ("Minus", 0x1b),
    ("8", 0x1c),
    ("0", 0x1d),
    ("RightBracket", 0x1e),
    ("O", 0x1f),
    ("U", 0x20),
    ("LeftBracket", 0x21),
    ("I", 0x22),
    ("P", 0x23),
    ("Return", 0x24),
    ("L", 0x25),
    ("J", 0x26),
    ("Quote", 0x27),
    ("K", 0x28),
    ("Semicolon", 0x29),
    ("Backslash", 0x2a),
    ("Comma", 0x2b),
    ("Slash", 0x2c),
    ("N", 0x2d),
    ("M", 0x2e),
    ("Period", 0x2f),
    ("Tab", 0x30),
    ("Space", 0x31),
    ("Grave", 0x32),
    ("Delete", 0x33),
    ("Escape", 0x35),
    ("F17", 0x40),
    ("KeypadDecimal", 0x41),
    ("KeypadMultiply", 0x43),
    ("KeypadPlus", 0x45),
    ("KeypadClear", 0x47),
    ("VolumeUp", 0x48),
    ("VolumeDown", 0x49),
    ("Mute", 0x4a),
    ("KeypadDivide", 0x4b),
    ("KeypadEnter", 0x4c),
    ("KeypadMinus", 0x4e),
    ("F18", 0x4f),
    ("F19", 0x50),
    ("KeypadEquals", 0x51),
    ("Keypad0", 0x52),
    ("Keypad1", 0x53),
    ("Keypad2", 0x54),
    ("Keypad3", 0x55),
    ("Keypad4", 0x56),
    ("Keypad5", 0x57),
    ("Keypad6", 0x58),
    ("Keypad7", 0x59),
    ("F20", 0x5a),
    ("Keypad8", 0x5b),
    ("Keypad9", 0x5c),
    ("JIS_Yen", 0x5d),
    ("JIS_Underscore", 0x5e),
    ("JIS_KeypadComma", 0x5f),
    ("F5", 0x60),
    ("F6", 0x61),
    ("F7", 0x62),
    ("F3", 0x63),
    ("F8", 0x64),
    ("F9", 0x65),
    ("JIS_Eisu", 0x66),
    ("F11", 0x67),
    ("JIS_Kana", 0x68),
    ("F13", 0x69),
    ("F16", 0x6a),
    ("F14", 0x6b),
    ("F10", 0x6d),
    ("ContextualMenu", 0x6e),
    ("F12", 0x6f),
    ("F15", 0x71),
    ("Help", 0x72),
    ("Home", 0x73),
    ("PageUp", 0x74),
    ("ForwardDelete", 0x75),
    ("F4", 0x76),
    ("End", 0x77),
    ("F2", 0x78),
    ("PageDown", 0x79),
    ("F1", 0x7a),
    ("LeftArrow", 0x7b),
    ("RightArrow", 0x7c),
    ("DownArrow", 0x7d),
    ("UpArrow", 0x7e),
];

/// The modifier keys of `Events.h`, which cannot trigger a binding.
const MODIFIER_KEYS: [&str; 10] = [
    "Command",
    "Shift",
    "CapsLock",
    "Option",
    "Control",
    "RightCommand",
    "RightShift",
    "RightOption",
    "RightControl",
    "Function",
];

/// Hyprland's names (xkb keysyms) that differ from the macOS ones, for the error.
const HYPRLAND_NAMES: [(&str, &str); 23] = [
    ("left", "LeftArrow"),
    ("right", "RightArrow"),
    ("up", "UpArrow"),
    ("down", "DownArrow"),
    ("backspace", "Delete"),
    ("apostrophe", "Quote"),
    ("bracketleft", "LeftBracket"),
    ("bracketright", "RightBracket"),
    ("prior", "PageUp"),
    ("next", "PageDown"),
    ("enter", "Return"),
    ("esc", "Escape"),
    ("insert", "Help"),
    ("kp_enter", "KeypadEnter"),
    ("kp_add", "KeypadPlus"),
    ("kp_subtract", "KeypadMinus"),
    ("kp_multiply", "KeypadMultiply"),
    ("kp_divide", "KeypadDivide"),
    ("kp_decimal", "KeypadDecimal"),
    ("kp_equal", "KeypadEquals"),
    ("xf86audioraisevolume", "VolumeUp"),
    ("xf86audiolowervolume", "VolumeDown"),
    ("xf86audiomute", "Mute"),
];

/// The highest `mouse:N`: `CGMouseButton` numbers go up to 31.
pub const MAX_BUTTON: u32 = 31;

/// The virtual key code named `name`, ignoring case.
pub fn keycode(name: &str) -> Option<u16> {
    KEYS.iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|&(_, code)| code)
}

/// What sets a binding off besides its modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Trigger {
    Key(u16),
    /// A `CGMouseButton`.
    Mouse(u32),
    /// Any key or button with no other binding in the submap.
    Catchall,
}

/// A parsed key string. `sup` stands for `SUPER` and its aliases, which become
/// Option or Command once the config is read ([`Combo::modifiers`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Combo {
    pub mods: Modifiers,
    pub sup: bool,
    pub trigger: Trigger,
}

impl Combo {
    pub fn modifiers(&self, sup: Modifiers) -> Modifiers {
        if self.sup {
            self.mods.with(sup)
        } else {
            self.mods
        }
    }
}

/// Why a key string was not taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyError {
    /// The string is wrong, as Hyprland would say too.
    Bad(String),
    /// Hyprland takes it, MeguriWM does not.
    Unsupported(String),
}

enum Element {
    Mod(Modifiers),
    Super,
}

fn modifier(upper: &str) -> Result<Option<Element>, KeyError> {
    Ok(Some(match upper {
        "SHIFT" => Element::Mod(Modifiers::SHIFT),
        "CTRL" | "CONTROL" => Element::Mod(Modifiers::CONTROL),
        "ALT" | "MOD1" | "OPT" | "OPTION" => Element::Mod(Modifiers::OPTION),
        "CMD" | "COMMAND" => Element::Mod(Modifiers::COMMAND),
        "SUPER" | "WIN" | "LOGO" | "MOD4" | "META" => Element::Super,
        "CAPS" | "MOD2" | "MOD3" | "MOD5" => {
            return Err(KeyError::Bad(format!(
                "{upper} is not a modifier on macOS; use SHIFT, CTRL, ALT (Option), CMD or SUPER"
            )));
        }
        "SHIFT_L" | "SHIFT_R" | "CONTROL_L" | "CTRL_L" | "CONTROL_R" | "CTRL_R" | "ALT_L"
        | "ALT_R" | "SUPER_L" | "SUPER_R" => {
            return Err(KeyError::Unsupported(format!(
                "modifier keys as triggers ({upper})"
            )));
        }
        _ => return Ok(None),
    }))
}

/// Parses a key string: modifiers then one key, separated by `+` (spaces around
/// the parts are dropped, and so are empty parts).
pub fn parse(keys: &str) -> Result<Combo, KeyError> {
    let bad = |m: String| Err(KeyError::Bad(m));
    if keys == "catchall" {
        return Ok(Combo {
            mods: Modifiers::default(),
            sup: false,
            trigger: Trigger::Catchall,
        });
    }
    let parts: Vec<&str> = keys
        .split('+')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return bad("A bind requires a key".into());
    }
    for (i, p) in parts.iter().enumerate() {
        if parts[..i].iter().any(|q| q.eq_ignore_ascii_case(p)) {
            return bad("Repeated key in the key string".into());
        }
    }
    let mut mods = Modifiers::default();
    let mut sup = false;
    let mut triggers = Vec::new();
    for part in parts {
        if let Some(element) = modifier(&part.to_ascii_uppercase())? {
            if !triggers.is_empty() {
                return bad("Modifiers cannot appear after keys".into());
            }
            match element {
                Element::Mod(m) => mods = mods.with(m),
                Element::Super => sup = true,
            }
            continue;
        }
        triggers.push(trigger(part)?);
    }
    let trigger = match triggers[..] {
        [] => return bad("A bind requires a trigger".into()),
        [t] => t,
        [..] if triggers.iter().any(|t| matches!(t, Trigger::Mouse(_))) => {
            return bad("External events cannot be combined with other keys".into());
        }
        [..] => {
            return Err(KeyError::Unsupported("chords of more than one key".into()));
        }
    };
    Ok(Combo { mods, sup, trigger })
}

fn trigger(part: &str) -> Result<Trigger, KeyError> {
    let lower = part.to_ascii_lowercase();
    if let Some(n) = lower.strip_prefix("mouse:") {
        let button = n.parse::<u32>().ok().filter(|&b| b <= MAX_BUTTON);
        return match button {
            Some(b) => Ok(Trigger::Mouse(b)),
            None => Err(KeyError::Bad(format!(
                "Unknown mouse button: {part}; buttons are CGMouseButton numbers from 0 to \
                 {MAX_BUTTON} (mouse:0 is the left button, Hyprland's mouse:272; mouse:1 the \
                 right one)"
            ))),
        };
    }
    if let Some(n) = lower.strip_prefix("code:") {
        return n
            .parse::<u16>()
            .map(Trigger::Key)
            .map_err(|_| KeyError::Bad(format!("Unknown key code: {part}")));
    }
    if matches!(
        lower.as_str(),
        "mouse_up" | "mouse_down" | "mouse_left" | "mouse_right"
    ) {
        return Err(KeyError::Unsupported(format!("scroll bindings ({part})")));
    }
    if lower.starts_with("switch:") {
        return Err(KeyError::Unsupported(format!("switches ({part})")));
    }
    if lower == "catchall" {
        return Err(KeyError::Bad(
            "catchall must be the whole key string".into(),
        ));
    }
    if let Some(code) = keycode(part) {
        return Ok(Trigger::Key(code));
    }
    if MODIFIER_KEYS.iter().any(|m| m.eq_ignore_ascii_case(part)) {
        return Err(KeyError::Unsupported(format!(
            "modifier keys as triggers ({part})"
        )));
    }
    let hint = HYPRLAND_NAMES
        .iter()
        .find(|(h, _)| *h == lower)
        .map(|(_, ours)| (*ours).to_owned())
        .or_else(|| {
            lower
                .strip_prefix("kp_")
                .filter(|d| d.len() == 1 && d.as_bytes()[0].is_ascii_digit())
                .map(|d| format!("Keypad{d}"))
        });
    Err(KeyError::Bad(match hint {
        Some(ours) => format!("Unknown key: {part}; on macOS it is {ours}"),
        None => format!(
            "Unknown key: {part}; keys are named after macOS's virtual key codes (A, 1, \
             Minus, Return, Space, LeftArrow, F1, Keypad1, ...)"
        ),
    }))
}

/// The key string as `hl.unbind` compares it: without whitespace, in lower case.
pub fn unbind_form(keys: &str) -> String {
    keys.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPT: Modifiers = Modifiers::OPTION;

    fn combo(mods: Modifiers, sup: bool, trigger: Trigger) -> Result<Combo, KeyError> {
        Ok(Combo { mods, sup, trigger })
    }

    #[test]
    fn modifiers_come_first_and_keys_ignore_case() {
        assert_eq!(
            parse("SUPER + h"),
            combo(Modifiers::default(), true, Trigger::Key(0x04))
        );
        assert_eq!(
            parse("super+SHIFT +  Space"),
            combo(Modifiers::SHIFT, true, Trigger::Key(0x31))
        );
        assert_eq!(
            parse("ALT + + return"),
            combo(OPT, false, Trigger::Key(0x24))
        );
        assert_eq!(
            parse("CMD + OPTION + code:4"),
            combo(Modifiers::COMMAND.with(OPT), false, Trigger::Key(4))
        );
        assert_eq!(
            parse("CTRL + 0"),
            combo(Modifiers::CONTROL, false, Trigger::Key(0x1d))
        );
        assert_eq!(
            parse("SUPER + mouse:1"),
            combo(Modifiers::default(), true, Trigger::Mouse(1))
        );
        assert_eq!(
            parse("catchall"),
            combo(Modifiers::default(), false, Trigger::Catchall)
        );
    }

    #[test]
    fn super_becomes_option_or_command() {
        let c = parse("SUPER + ALT + x").unwrap();
        assert_eq!(c.modifiers(OPT), OPT);
        assert_eq!(
            c.modifiers(Modifiers::COMMAND),
            Modifiers::COMMAND.with(OPT)
        );
    }

    #[test]
    fn wrong_strings_are_errors_and_hyprland_only_ones_unsupported() {
        for bad in [
            "",
            " + ",
            "SUPER",
            "h + SUPER",
            "SUPER + super + h",
            "SUPER + left",
            "SUPER + BackSpace",
            "SUPER + mouse:272",
            "SUPER + mouse:x",
            "CAPS + a",
            "MOD2 + a",
            "SUPER Q",
            "SUPER + exclam",
            "mouse:0 + a",
            "SUPER + catchall",
        ] {
            assert!(
                matches!(parse(bad), Err(KeyError::Bad(_))),
                "{bad:?}: {:?}",
                parse(bad)
            );
        }
        for unsupported in [
            "SUPER_L",
            "SUPER + a + b",
            "SUPER + mouse_down",
            "switch:Lid",
            "RightOption",
            "SUPER + CapsLock",
        ] {
            assert!(
                matches!(parse(unsupported), Err(KeyError::Unsupported(_))),
                "{unsupported:?}: {:?}",
                parse(unsupported)
            );
        }
        let Err(KeyError::Bad(m)) = parse("SUPER + left") else {
            unreachable!()
        };
        assert!(m.contains("LeftArrow"), "{m}");
        let Err(KeyError::Bad(m)) = parse("KP_1") else {
            unreachable!()
        };
        assert!(m.contains("Keypad1"), "{m}");
    }

    #[test]
    fn unbind_compares_without_spaces_or_case() {
        assert_eq!(unbind_form("SUPER + Q"), "super+q");
        assert_ne!(unbind_form("WIN + Q"), unbind_form("SUPER + Q"));
    }

    #[test]
    fn key_names_are_unique() {
        for (i, (a, _)) in KEYS.iter().enumerate() {
            assert!(
                KEYS[..i].iter().all(|(b, _)| !a.eq_ignore_ascii_case(b)),
                "{a}"
            );
        }
        assert_eq!(KEYS.len(), 110);
    }
}
