# MeguriWM Key Strings, Modifiers & macOS Virtual Key Names

## Contents
1. [Modifiers](#1-modifiers)
2. [Special Triggers](#2-special-triggers) (`mouse:N`, `code:N`, `catchall`)
3. [Hyprland (XKB) → MeguriWM (macOS) Translation Table](#3-hyprland-xkb--meguriwm-macos-translation-table)
4. [Complete List of All 110 macOS Virtual Key Names](#4-complete-list-of-all-110-macos-virtual-key-names)

Key strings follow Hyprland's grammar: `"MOD + MOD + Key"` (case-insensitive, surrounding whitespace ignored, duplicate parts are an error, modifiers must precede the trigger key).

Keys are matched by **physical key position** (macOS HIToolbox `Events.h` virtual keycodes, with `kVK_ANSI_` / `kVK_` stripped).

---

## 1. Modifiers

| Modifier Token(s) | macOS Key | Notes |
|---|---|---|
| `SUPER`, `WIN`, `LOGO`, `MOD4`, `META` | **Option** (default) or **Command** | Controlled by `meguriwm.super = "option"` (default) or `"command"` |
| `ALT`, `MOD1`, `OPT`, `OPTION` | Option | Always Option regardless of `meguriwm.super` |
| `CMD`, `COMMAND` | Command | Always Command regardless of `meguriwm.super` |
| `SHIFT` | Shift | |
| `CTRL`, `CONTROL` | Control | |

### Unsupported / Invalid Modifiers
- **Errors**: `CAPS`, `MOD2`, `MOD3`, `MOD5` (not macOS modifiers).
- **Left out (unsupported)**: left/right-specific modifiers (`SUPER_L`, `SUPER_R`, `SHIFT_L`, `SHIFT_R`, `CTRL_L`, `CTRL_R`, `CONTROL_L`, `CONTROL_R`, `ALT_L`, `ALT_R`), and bare modifier keys as triggers (`Command`, `Shift`, `CapsLock`, `Option`, `Control`, `RightCommand`, `RightShift`, `RightOption`, `RightControl`, `Function`).
- Modifiers require an **exact match** unless `{ ignore_mods = true }` is set on `hl.bind`.

---

## 2. Special Triggers

| Syntax | Meaning | Support |
|---|---|---|
| `mouse:0` | Left mouse button (`CGMouseButton`) | Only with `hl.dsp.window.drag()` or `hl.dsp.window.resize()` (either one) |
| `mouse:1` | Right mouse button (`CGMouseButton`) | Only with `hl.dsp.window.drag()` or `hl.dsp.window.resize()` (either one) |
| `mouse:2` .. `mouse:31` | Other `CGMouseButton` numbers | Valid syntax, but left out in MeguriWM |
| `code:<decimal>` | macOS virtual keycode in **decimal** (e.g., `code:4` = `H`) | Valid; **NOT** XKB keycodes! |
| `catchall` | Any unmatched key in a submap | Allowed **only** inside `hl.define_submap`, with no modifiers. The whole string must be exactly `"catchall"` (see below) |
| `mouse_up`, `mouse_down`, `mouse_left`, `mouse_right` | Scroll wheel | Unsupported (binding left out) |
| `switch:<name>` | Hardware switches (lid, etc.) | Unsupported (binding left out) |
| `Key1 + Key2` | Multi-key chords | Unsupported (binding left out) |

- **Mouse buttons**: either `mouse:0` or `mouse:1` may be bound to either `hl.dsp.window.drag()` or `hl.dsp.window.resize()` (e.g. `"SUPER + mouse:0"` → drag and `"SUPER + mouse:1"` → resize, or the other way round). Binding them to any other dispatcher or to a Lua function, binding `drag()`/`resize()` to a keyboard key, or using `mouse:2`..`mouse:31` leaves the binding out with a notice.
- **`catchall` is matched exactly**: unlike normal key strings, it is **case-sensitive** and must have **no leading/trailing spaces** and no modifiers. `"catchall"` works; `"CATCHALL"`, `"Catchall"`, `" catchall "` and `"SUPER + catchall"` are errors.

---

## 3. Hyprland (XKB) → MeguriWM (macOS) Translation Table

| Hyprland / XKB Name | MeguriWM / macOS Name | Notes |
|---|---|---|
| `left` | `LeftArrow` | |
| `right` | `RightArrow` | |
| `up` | `UpArrow` | |
| `down` | `DownArrow` | |
| `BackSpace` | `Delete` | **Caution**: `Delete` on macOS is Backspace! |
| `Delete` (forward delete) | `ForwardDelete` | Using `Delete` binds Backspace instead |
| `Enter` | `Return` | `Return` also works in Hyprland |
| `Esc` | `Escape` | `Escape` also works in Hyprland |
| `apostrophe` | `Quote` | |
| `bracketleft` | `LeftBracket` | |
| `bracketright` | `RightBracket` | |
| `Prior` | `PageUp` | |
| `Next` | `PageDown` | |
| `Insert` | `Help` | |
| `KP_0` .. `KP_9` | `Keypad0` .. `Keypad9` | |
| `KP_Enter` | `KeypadEnter` | |
| `KP_Add` | `KeypadPlus` | |
| `KP_Subtract` | `KeypadMinus` | |
| `KP_Multiply` | `KeypadMultiply` | |
| `KP_Divide` | `KeypadDivide` | |
| `KP_Decimal` | `KeypadDecimal` | |
| `KP_Equal` | `KeypadEquals` | |
| `XF86AudioRaiseVolume` | `VolumeUp` | |
| `XF86AudioLowerVolume` | `VolumeDown` | |
| `XF86AudioMute` | `Mute` | |
| `mouse:272` | `mouse:0` | Left mouse button |
| `mouse:273` | `mouse:1` | Right mouse button |

---

## 4. Complete List of All 110 macOS Virtual Key Names

All names are case-insensitive. Decimal keycode can also be written as `code:<dec>`.

### Letters (26)
`A` (`0x00`), `B` (`0x0b`), `C` (`0x08`), `D` (`0x02`), `E` (`0x0e`), `F` (`0x03`), `G` (`0x05`), `H` (`0x04`), `I` (`0x22`), `J` (`0x26`), `K` (`0x28`), `L` (`0x25`), `M` (`0x2e`), `N` (`0x2d`), `O` (`0x1f`), `P` (`0x23`), `Q` (`0x0c`), `R` (`0x0f`), `S` (`0x01`), `T` (`0x11`), `U` (`0x20`), `V` (`0x09`), `W` (`0x0d`), `X` (`0x07`), `Y` (`0x10`), `Z` (`0x06`)

### Top-Row Digits (10)
`1` (`0x12`), `2` (`0x13`), `3` (`0x14`), `4` (`0x15`), `5` (`0x17`), `6` (`0x16`), `7` (`0x1a`), `8` (`0x1c`), `9` (`0x19`), `0` (`0x1d`)

### Punctuation & Whitespace (15)
`Minus` (`0x1b`), `Equal` (`0x18`), `LeftBracket` (`0x21`), `RightBracket` (`0x1e`), `Backslash` (`0x2a`), `Semicolon` (`0x29`), `Quote` (`0x27`), `Comma` (`0x2b`), `Period` (`0x2f`), `Slash` (`0x2c`), `Grave` (`0x32`), `Tab` (`0x30`), `Space` (`0x31`), `Return` (`0x24`), `Delete` (`0x33`, Backspace)

### Navigation & Editing (12)
`Escape` (`0x35`), `ForwardDelete` (`0x75`), `LeftArrow` (`0x7b`), `RightArrow` (`0x7c`), `DownArrow` (`0x7d`), `UpArrow` (`0x7e`), `Home` (`0x73`), `End` (`0x77`), `PageUp` (`0x74`), `PageDown` (`0x79`), `Help` (`0x72`), `ContextualMenu` (`0x6e`)

### Function Keys (20)
`F1` (`0x7a`), `F2` (`0x78`), `F3` (`0x63`), `F4` (`0x76`), `F5` (`0x60`), `F6` (`0x61`), `F7` (`0x62`), `F8` (`0x64`), `F9` (`0x65`), `F10` (`0x6d`), `F11` (`0x67`), `F12` (`0x6f`), `F13` (`0x69`), `F14` (`0x6b`), `F15` (`0x71`), `F16` (`0x6a`), `F17` (`0x40`), `F18` (`0x4f`), `F19` (`0x50`), `F20` (`0x5a`)

### Keypad (18)
`Keypad0` (`0x52`), `Keypad1` (`0x53`), `Keypad2` (`0x54`), `Keypad3` (`0x55`), `Keypad4` (`0x56`), `Keypad5` (`0x57`), `Keypad6` (`0x58`), `Keypad7` (`0x59`), `Keypad8` (`0x5b`), `Keypad9` (`0x5c`), `KeypadDecimal` (`0x41`), `KeypadMultiply` (`0x43`), `KeypadPlus` (`0x45`), `KeypadClear` (`0x47`), `KeypadDivide` (`0x4b`), `KeypadEnter` (`0x4c`), `KeypadMinus` (`0x4e`), `KeypadEquals` (`0x51`)

### Audio / Media (3)
`VolumeUp` (`0x48`), `VolumeDown` (`0x49`), `Mute` (`0x4a`)

### ISO & JIS Keys (6)
`ISO_Section` (`0x0a`), `JIS_Yen` (`0x5d`), `JIS_Underscore` (`0x5e`), `JIS_KeypadComma` (`0x5f`), `JIS_Eisu` (`0x66`), `JIS_Kana` (`0x68`)
