---
name: meguriwm
description: >-
  Write, edit, debug, and validate MeguriWM Lua configs (meguriwm.lua) for the
  Hyprland-compatible tiling window manager on macOS 26 (Apple silicon). Use when
  the user works with hl.config options (dwindle and scrolling layouts, borders,
  gradients, inner glow, opacity, dim/blur, shadows), hl.bind keybindings, hl.dsp
  dispatchers and layoutmsg, submaps, window and workspace rules, scratchpads,
  animations and curves, HUD notifications, multi-monitor setups, Lua events,
  timers, or hl.get_* queries, runs meguriwm config check, or ports a Hyprland
  Lua config to macOS. Do not use for modifying MeguriWM's Rust source code itself.
---

# MeguriWM Lua Configuration

MeguriWM implements Hyprland 0.57.0's Lua API (`hl.*`) on embedded Lua 5.5, adapted to macOS. Features it does not implement still parse, but emit stderr notices instead of acting. A finished config passes `meguriwm config check` with `0 errors` and no unintended notices.

## Workflow

### 1. Inspect the environment (for app, title, or monitor rules)

```sh
meguriwm debug windows           # displays (names, UUIDs), managed/unmanaged status, frames, titles, app names
meguriwm debug windows --redact  # same, with window titles redacted
meguriwm msg windows             # JSON of managed windows (includes class, title, layout) from a running MeguriWM
meguriwm msg monitors            # JSON of displays (names, UUIDs, reserved insets) from a running MeguriWM
```

- `debug windows` needs Accessibility permission; window titles also need Screen Recording.
- `debug windows` does **not** print bundle IDs. Get the `class` value from `meguriwm msg windows` (`class`), or with:
  ```sh
  osascript -e 'id of app "Safari"'
  mdls -name kMDItemCFBundleIdentifier -raw /Applications/Safari.app
  ```
  or, inside a running MeguriWM, read `w.class` from `hl.get_windows()` in a binding or event callback.

### 2. Author the config

Start from a template in `assets/` or write directly. Open only the `references/` file the task needs (see the routing table below).

### 3. Validation loop

```sh
meguriwm config check --config ~/.config/meguriwm/meguriwm.lua
# inside the MeguriWM repository:
cargo run --bin meguriwm -- config check --config <path>
```

1. Run the check. It exits `1` when there are errors.
2. Read the errors **and** the stderr notices: `... no effect in MeguriWM` and `... not supported by MeguriWM, so their bindings are left out`.
3. Fix every error and every notice the user did not intend, then run the check again.
4. Repeat until it reports `0 errors` and only intended notices remain.

`config check` runs top-level Lua (including `os.execute` and `io`), but skips `hl.exec_cmd`, bindings, timers, and event callbacks, and touches neither WindowServer nor the Dock. Callback bodies are therefore not exercised by the check, so review them by reading.

### 4. Restart reminder

Tell the user to restart MeguriWM when the change sets `general.border_size`, or turns animations on while MeguriWM was launched with `--no-animations`. Everything else applies on save.

## Config lifecycle

**Discovery order**
1. `--config <file>` (must exist)
2. `$MEGURIWM_CONFIG` (must exist)
3. `$XDG_CONFIG_HOME/meguriwm/meguriwm.lua`, only when `XDG_CONFIG_HOME` is absolute
4. `~/.config/meguriwm/meguriwm.lua`
5. Otherwise the built-in config; no file is created. A file created later is picked up only after a restart.

**Runtime**
- Lua 5.5 with the full standard library (no sandbox); `debug.sethook`/`debug.gethook` are removed.
- Watchdog limits: `1500 ms` for the config load, `100 ms` for a binding callback, `hl.dispatch(fn)`, or `hl.define_submap`, `50 ms` for an event or `hl.timer` callback.
- `print(...)` writes to stderr as `lua: ...`. Under the launchd service the log is `~/Library/Logs/meguriwm/meguriwm.log`.
- A runtime error at top level stops the load there; everything registered before it stays active.

**Reload**
- Auto-reload watches the main file, every `require`d file, and directories behind glob `require`s with kqueue and a `100 ms` debounce. `misc.disable_autoreload = true` turns it off; `hl.dsp.reload_config()` reloads on demand.
- A reload builds a fresh Lua state (`config.unload` fires on the old one, `config.reloaded` on the new one).
- On reload, a syntax error or unreadable file keeps the previous config.
- At startup and on reload alike, a config with errors and **0 active bindings** is replaced by the built-in config so keys still work. The broken files stay watched, so saving a fix reloads.
- Calls to `hl.config`, `hl.curve`, `hl.animation`, `hl.bind`, `hl.unbind`, `hl.workspace_rule`, `hl.window_rule`, or `:set_enabled` from a binding, event, or timer apply live without a reload.

**Modular `require`**
- `./` and `../` resolve relative to the config file's directory, `~/` under `$HOME`, `/` is absolute. Each tries the exact path, then `.lua`, then `/init.lua`.
- Plain module names use `package.path`, which starts with `<config_dir>/?.lua;<config_dir>/?/init.lua`.
- Globs such as `require("./conf.d/*.lua")` load matching files in sorted order, return an array of their results, and watch the directory for new files.
- A module with an error returns `{}` and the rest of the config keeps loading; only a missing module raises an error.

## Pitfalls and differences from Hyprland

1. **`SUPER` is Option by default.** Use `hl.config({ meguriwm = { super = "command" } })` to make it Command (`"option" | "command"`).
2. **Keys are macOS HIToolbox virtual key names, not XKB keysyms**: `LeftArrow`/`RightArrow`/`UpArrow`/`DownArrow`, `Delete` (= Backspace), `ForwardDelete`, `Return`, `Escape`, `Quote`, `Grave`, `Keypad0`..`Keypad9`, `VolumeUp`. Keys match by physical position, and `code:N` takes a macOS virtual keycode.
3. **Mouse buttons are `mouse:0` (left) and `mouse:1` (right)**, not `mouse:272`/`mouse:273`. Only `hl.dsp.window.drag()` and `hl.dsp.window.resize()` (no `x`/`y`) can bind to them, and either button works for either action. Mouse buttons cannot run Lua functions; scroll triggers are unsupported. A plain left press (no modifier) on a tile's title bar or on the edge between tiles already moves or resizes it without any binding: turn that off with `meguriwm.mouse.drag_title_bar` / `meguriwm.mouse.resize_on_border`, or size it with `meguriwm.mouse.title_bar_height` / `meguriwm.mouse.border_grab_area`. An edge only grabs where the layout has a split for it to move (the shared edge between two tiles; for an outer edge, the opposite side's split): the only tile of a workspace, or the top and bottom of a tile as tall as the area, has none, so a plain drag there stays the app's. The title-bar move is left to apps that draw their own title bar (browsers, Electron), and no plain grab takes a press under a system overlay such as the screenshot selection.
4. **`catchall` must be exactly `"catchall"`** (lowercase, no surrounding spaces) and works only inside submaps.
5. **Bindings fire only while a managed app is frontmost**, including `exec_cmd` and Lua-callback bindings. Mouse drag/resize works over any managed window.
6. **Workspaces are `1`..`10` plus `special`/`special:<name>`.** `+N`/`-N` clamp at `1`..`10`; `r+N`/`r-N`/`r~N` count within the focused monitor. No `name:`, `e+1`, `m~1`, or `empty`. Supported layouts are `"dwindle"` (default) and `"scrolling"` (set globally via `general.layout` or per-workspace via `hl.workspace_rule({ layout = ... })` on static filters only; no master/monocle).
7. **Window `class` is the macOS bundle ID** (e.g. `com.apple.Safari`), or the app name when there is none. Rule regexes are Rust `regex` **full-string** matches: use `.*` for partial matches, `(?i)` for case-insensitive, and the `negative:` prefix to invert.
8. **Never call `hl.get_*` at top level**: the core is not up yet, and does not exist during `config check`. Query inside `hl.on("hyprland.start", ...)`, a binding, or another callback. Likewise, never enter a submap at top level.
9. **Always call dispatcher factories**: `hl.dsp.focus({ direction = "left" })`, not `hl.dsp.focus`. To run a dispatcher from Lua, use `hl.dispatch(dsp)`, never `dsp()`.
10. **Borders support multi-color gradients (up to 10 colors) and rotation (`borderangle`)** via Core Animation (CPU fallback uses only the first color). Inner glow (`decoration.glow.*`) takes a single color (a gradient emits a notice and uses the first color). Colors: `0xAARRGGBB` is ARGB, while `#rrggbbaa` and `rgba(RRGGBBAA)` are RGBA. Gaps are an integer or `{ top, right, bottom, left }`; strings like `"5 10"` are errors.
11. **16 of Hyprland's 53 dispatchers are active, 37 are unsupported.** `hl.dsp.layout(msg)` supports both dwindle and scrolling `layoutmsg` commands (master/monocle messages are left out). There is no `window.close`, `kill`, or `fullscreen`; windows close natively with Cmd+W / Cmd+Q. Dispatchers always target the focused window, and a `window = ...` selector is not supported.
12. **`hl.get_monitor_at(x, y)` or `hl.get_monitor_at({ x = x, y = y })`** takes named keys, not a positional `{ x, y }` array.
13. **`no_shadow = false` in a later matching `hl.workspace_rule` overrides an earlier `no_shadow = true`**, unless `decoration.shadow.enabled = false` turns shadows off everywhere.
14. **Unsupported modifiers**: `CAPS`, `MOD2`, `MOD3`, `MOD5` are errors. Left/right variants (`SUPER_L`), bare modifier triggers, multi-key chords, and `switch:*` leave the binding out.
15. **`hl.exec_cmd` / `hl.dsp.exec_cmd` inherit `MEGURIWM_SOCKET`** pointing to the running IPC socket (overrideable via `hl.env("MEGURIWM_SOCKET", ...)`), so launched scripts can call `meguriwm msg` directly.
16. **Notifications (`hl.notification.create`) survive config reloads** and live in the HUD; a `:pause()` hold is released automatically if its handle is garbage-collected. `config check` renders nothing.

## Quick-start skeleton

```lua
hl.config({
    general = {
        gaps_in = 5,
        gaps_out = 12,
        border_size = 2, -- restart required after changing
        col = { active_border = "#33ccff", inactive_border = "0xff444444" },
    },
    decoration = { inactive_opacity = 0.92 },
})

hl.bind("SUPER + Return", hl.dsp.exec_cmd("open -na Ghostty"))
hl.bind("SUPER + h", hl.dsp.focus({ direction = "left" }))
hl.bind("SUPER + SHIFT + h", hl.dsp.window.swap({ direction = "left" }))
hl.bind("SUPER + F", hl.dsp.window.float({ action = "toggle" }))
hl.bind("SUPER + mouse:0", hl.dsp.window.drag(), { mouse = true })

for i = 1, 10 do
    local key = tostring(i % 10)
    hl.bind("SUPER + " .. key, hl.dsp.focus({ workspace = i }))
    hl.bind("SUPER + SHIFT + " .. key, hl.dsp.window.move({ workspace = i, follow = false }))
end

hl.window_rule({ match = { class = "com\\.apple\\.systempreferences" }, float = true, center = true })
```

## Routing table

| When to read | File |
|---|---|
| Any `hl.config` key (all 125 active keys + 2 conditional blur keys, including `dwindle.*`, `group.*`, `scrolling.*`, `meguriwm.scrolling.*`, inner glow, dim/blur), color/gap formats, `hl.curve` bezier/spring, `hl.animation` tree (`borderangle` included) and workspace switch styles, live vs restart-only changes, `require` layouts | [references/config-and-animations.md](references/config-and-animations.md) |
| Every `hl.*` function (`hl.notification.*`, `hl.get_scrolling_offset`/`set_scrolling_offset`), the 16 active `hl.dsp.*` dispatchers (including dwindle & scrolling `hl.dsp.layout`) and 37 unsupported ones, `hl.bind` options, handle methods (`HL.Notification` included), the 20 `hl.get_*` queries, `HL.Window`/`HL.Workspace`/`HL.Monitor` fields, the 16 firing and 20 quiet `hl.on` events, submap and scripting patterns | [references/api-reference.md](references/api-reference.md) |
| Key names (all 110 macOS virtual keys), modifiers, `mouse:0`/`mouse:1`, `code:N`, `catchall`, translating Hyprland (XKB) key names | [references/keys.md](references/keys.md) |
| `hl.workspace_rule` filter grammar (`layout` included), `hl.window_rule` static (`scrolling_width` included) and dynamic (`no_shadow`, `dim_around`, `border_size`, `border_color`) matchers and effects, muParser expressions for `size`/`move` | [references/rules-syntax.md](references/rules-syntax.md) |
| Starting a clean daily-driver config | [assets/minimal.lua](assets/minimal.lua) |
| Seeing active features in one file (dwindle & scrolling, gradients, glow, dim/blur, notifications, timers, events, submaps, rules) | [assets/full.lua](assets/full.lua) |
| Niri-style scrolling layout: tape options, trackpad/wheel gestures, `scrolling_width`, `hl.dsp.layout` scrolling commands, camera offset API | [assets/scrolling-layout.lua](assets/scrolling-layout.lua) |
| Multiple displays: per-monitor workspaces and gaps, `r+N`/`r~N` cycling, cursor warp | [assets/multi-monitor.lua](assets/multi-monitor.lua) |
| macOS app rules, muParser placement, dynamic `no_shadow`/`dim_around`/`border_color`/`border_size`, smart gaps, per-workspace layout, several scratchpads | [assets/rules-and-scratchpads.lua](assets/rules-and-scratchpads.lua) |
| Curves, the animation tree (`borderangle` included), switch styles, gradient borders, inner glow, opacity fades, dim/blur, shadows | [assets/animations-and-appearance.lua](assets/animations-and-appearance.lua) |
| Modal and one-shot submaps, `hl.get_*`, `hl.dispatch`, `hl.notification.*`, `hl.dsp.layout`, all 16 `hl.on` events, `hl.timer`, live toggles | [assets/submaps-and-scripting.lua](assets/submaps-and-scripting.lua) |

Templates in `assets/` pass `meguriwm config check`; still run the validation loop after adapting one.
