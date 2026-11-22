# MeguriWM Lua API Reference (`hl.*`)

Complete reference of the `hl` global table, dispatchers, keybinding options, userdata handles, query objects, events, and unsupported Hyprland APIs. Config keys, value formats, and animations are in [config-and-animations.md](config-and-animations.md).

## Table of Contents

1. [Top-Level `hl` Functions](#1-top-level-hl-functions)
2. [Keybindings: `hl.bind` Options & Submaps](#2-keybindings-hlbind-options--submaps)
3. [All 15 Active Dispatchers (20 Usage Forms)](#3-all-15-active-dispatchers-20-usage-forms)
4. [Userdata Handle Methods & Fields](#4-userdata-handle-methods--fields)
5. [Query Functions (`hl.get_*`) & Selectors](#5-query-functions-hlget_--selectors)
6. [Live Query Object Fields](#6-live-query-object-fields)
7. [Events (`hl.on`)](#7-events-hlon)
8. [Unsupported `hl.dsp.*` Dispatchers](#8-unsupported-hldsp-dispatchers-left-out-if-bound)

---

## 1. Top-Level `hl` Functions

| Function | Status | Signature & Return |
|---|---|---|
| `hl.config(tbl)` | Active | Merges config keys (nested or dotted). Takes effect immediately at runtime too. See [config-and-animations.md](config-and-animations.md). |
| `hl.get_config(key)` | Active | Returns current value (`:` or `.` separators). Unknown key returns `nil, err`. Gaps return `{ top, right, bottom, left }`; gradients return `{ colors = { "0xAARRGGBB", ... }, angle = n }`. |
| `hl.curve(name, spec)` | Active | `{ type = "bezier", points = {{x1, y1}, {x2, y2}} }` or `{ type = "spring", stiffness = s, damping = d, mass = m }` (`dampening` alias accepted). |
| `hl.animation(spec)` | Active | `{ leaf = name, enabled = bool, speed = n, bezier = name \| spring = name, style = str }`. |
| `hl.bind(keys, action, [opts])` | Active | Returns `HL.Keybind` handle (or `nil` on error). |
| `hl.unbind(keys)` | Active | Removes binds whose key string matches `keys` after stripping whitespace and lowercasing (`"SUPER + Q"` does NOT unbind `"WIN + Q"`), or every bind with `"all"`. |
| `hl.define_submap(name, [reset,] fn)` | Active | Registers binds inside `fn` under `name`. Optional `reset` submap (`"reset"` → default) auto-transitions after a bind fires. |
| `hl.get_current_submap()` | Active | Returns current submap name (`""` for default). |
| `hl.dispatch(action)` | Active | Executes a `hl.dsp.*(...)` dispatcher or a Lua function immediately. Dispatcher → `{ ok = true, pass_event = false }` or `{ ok = false, error = msg, level = "error", code = code }` (`code`: `"unavailable"`, `"not_found"`, `"invalid_argument"`, `"execution_failed"`, `"invalid_state"` for a reload during config load). Lua function (100 ms budget) → its return value **directly** if non-`nil`; `nil` → `{ ok = true, pass_event = false }`; a Lua error → `{ ok = false, ..., code = "lua_error" }`. An invalid first argument logs an error and returns `nil`. |
| `hl.on(event, fn)` | Active | Subscribes to event. Returns `HL.EventSubscription`. |
| `hl.timer(fn, opts)` | Active | `opts = { timeout = ms, type = "repeat" \| "oneshot" }` (both required). `timeout` is **truncated to integer ms** and must be `> 0` after truncation (effectively `>= 1`; `0.5` is an error). Returns `HL.Timer` (or `nil` on error). |
| `hl.env(name, value, [dbus])` | Active | Sets env var for processes launched via `exec_cmd`. (`dbus = true` emits no-effect notice.) |
| `hl.exec_cmd(cmd, [rules])` | Active | Launches `/bin/sh -c <cmd>` detached in its own process group. (`rules` emits no-effect notice; skipped in `config check`.) |
| `hl.workspace_rule(spec)` | Active | Registers/merges workspace rule. Returns `HL.WorkspaceRule`. |
| `hl.window_rule(spec)` | Active | Registers/merges window rule. Returns `HL.WindowRule`. |
| `hl.version()` | Active | Returns `"0.57.0"`. |
| `hl.get_*` (20 functions) | Active* | See Section 5. (`get_layers` and `get_devices` emit no-effect notice and return `{}`.) |
| `hl.gesture`, `hl.layer_rule`, `hl.monitor`, `hl.device`, `hl.permission`, `hl.notification.create` | No-op | Emit `no effect` notice; return inert handle whose methods are no-ops. |
| `hl.is_key_down`, `hl.get_scrolling_offset`, `hl.set_scrolling_offset`, `hl.exec_scheduled_prop_refresh_immediately`, `hl.clear_crashed_lockscreen`, `hl.layout.register`, `hl.notification.get`, `hl.plugin.load`, `hl.plugin.unload` | No-op | Emit `no effect` notice; return `nil`. |

---

## 2. Keybindings: `hl.bind` Options & Submaps

`hl.bind(keys, action, [opts])` — `keys` is `"MOD + MOD + Key"` (case-insensitive, whitespace ignored, modifiers before the trigger); `action` is a called dispatcher (`hl.dsp.*(...)`) or a Lua function. Key names: see [keys.md](keys.md).

### Active Options
| Option | Effect |
|---|---|
| `repeating = true` | Also fire on key auto-repeat |
| `release = true` | Fire on key release instead of press |
| `non_consuming = true` | Also pass the key through to the frontmost app |
| `ignore_mods = true` | Match regardless of held modifiers |
| `submap_universal = true` | Active in every submap |
| `mouse = true` | Marks a mouse bind (readable as `Keybind.mouse`); a mouse bind is made by the `mouse:0`/`mouse:1` trigger |
| `description = "..."` / `desc = "..."` | Readable from the handle (`description`, `has_description`); a non-string is an error |

### Option Errors (binding is not created; returns `nil`)
- `repeating` with `release` (or `long_press`/`click`/`drag`) → `long_press / release is incompatible with repeat`
- `click` with `drag` → `click and drag are exclusive`
- `mouse` with `repeating`, `release`, `click`, `drag`, or `locked` → `mouse is exclusive`
- `"catchall"` outside a submap → error

### Left-Out & No-Effect Options
- `long_press`, `click`, `drag` → binding is **left out** (notice).
- `transparent`, `locked`, `dont_inhibit`, `allow_input_capture`, `device`, `auto_consuming` → `no effect` notice; the binding otherwise works.

### Mouse Buttons
`mouse:0` (left) and `mouse:1` (right) are `CGMouseButton` numbers. Only `hl.dsp.window.drag()` and `hl.dsp.window.resize()` (no `x`/`y`) may be bound to a mouse button, and **each may use `mouse:0` or `mouse:1`** (conventionally `mouse:0` for drag, `mouse:1` for resize). Buttons `mouse:2`+, Lua functions or other dispatchers on mouse buttons, and drag/resize on a key are left out.

```lua
hl.bind("SUPER + mouse:0", hl.dsp.window.drag())
hl.bind("SUPER + mouse:1", hl.dsp.window.resize())
```

### Submaps: `hl.define_submap(name, [reset,] fn)`
`fn` runs immediately (100 ms budget); every `hl.bind` inside it belongs to submap `name`. With the optional `reset` (a string, only when 3 arguments are given), the submap transitions to `reset` after any of its bindings fires (`"reset"` → default submap). Enter with `hl.dsp.submap(name)`; leave with `hl.dsp.submap("reset")`.

```lua
hl.bind("SUPER + R", hl.dsp.submap("resize"))
hl.define_submap("resize", function()
    hl.bind("h", hl.dsp.window.resize({ x = -40, y = 0, relative = true }), { repeating = true })
    hl.bind("Escape", hl.dsp.submap("reset"))
    hl.bind("catchall", hl.dsp.no_op())
end)
hl.define_submap("leader", "reset", function() -- one-shot
    hl.bind("t", hl.dsp.exec_cmd("open -na Ghostty"))
end)
```

---

## 3. All 15 Active Dispatchers (20 Usage Forms)

Always **call** the factory (`hl.dsp.focus({...})`, not `hl.dsp.focus`). Actions target the focused window. Directions: `"left"`/`"l"`, `"right"`/`"r"`, `"up"`/`"u"`/`"t"`, `"down"`/`"d"`/`"b"`.

| # | Dispatcher | Arguments & Behavior |
|---|---|---|
| 1 | `hl.dsp.focus({ direction = dir })` | Focus the neighbor window in `dir` (may cross displays; see `binds.window_direction_monitor_fallback`) |
| 2 | `hl.dsp.focus({ workspace = ws, on_current_monitor = bool })` | Switch workspace (`1`..`10`, `"+N"`, `"-N"`, `"r+N"`, `"r-N"`, `"r~N"`, `"special"`, `"special:<name>"`, or `HL.Workspace`). `on_current_monitor = true` brings it to the focused display |
| 3 | `hl.dsp.focus({ monitor = mon })` | Focus a display (monitor selector or `HL.Monitor`) |
| 4 | `hl.dsp.window.swap({ direction = dir })` | Swap the focused tile with its neighbor in `dir` |
| 5 | `hl.dsp.window.move({ direction = dir })` | Move the focused window in `dir` (crosses to the adjacent display at the edge; `group_aware` has no effect) |
| 6 | `hl.dsp.window.move({ workspace = ws, follow = bool })` | Move the focused window to `ws`; `follow` defaults to `true` (switch along), `false` moves silently |
| 7 | `hl.dsp.window.move({ monitor = mon, follow = bool })` | Move the focused window to `mon`'s shown workspace (`follow` defaults to `true`) |
| 8 | `hl.dsp.window.float({ action = act })` | `"toggle"` (default), `"enable"`/`"on"`, `"disable"`/`"off"` |
| 9 | `hl.dsp.window.pin({ action = act })` | Pin/unpin the focused **floating** window across workspaces (same `action` values) |
| 10 | `hl.dsp.window.resize({ x = dx, y = dy, relative = true })` | Resize the focused window by `dx`/`dy` pt (rounded; `relative = true` **required**). Tiles move their divider; floating windows grow about their center |
| 11 | `hl.dsp.window.drag()` | Mouse drag-move; bind to **`mouse:0` or `mouse:1`** (conventionally `mouse:0`) |
| 12 | `hl.dsp.window.resize()` | Mouse drag-resize (no `x`/`y`); bind to **`mouse:0` or `mouse:1`** (conventionally `mouse:1`) |
| 13 | `hl.dsp.workspace.toggle_special(name)` | Toggle special workspace (`name` omitted/empty → `special:special`; `"magic"` → `special:magic`; `"special:foo"` → `special:special:foo`) |
| 14 | `hl.dsp.workspace.move({ workspace = ws?, monitor = mon })` | Move workspace `ws` (omitted = the focused display's shown one) to `mon` (`monitor` required) |
| 15 | `hl.dsp.workspace.swap_monitors({ monitor1 = m1, monitor2 = m2 })` | Swap the shown workspaces of two displays (both required) |
| 16 | `hl.dsp.exec_cmd(cmd)` | Spawn `/bin/sh -c <cmd>` detached in its own process group, with `hl.env` variables (a 2nd rules argument has no effect) |
| 17 | `hl.dsp.submap(name)` | Enter submap `name` (`"reset"` or `""` → default). Fails with `not_found` if the submap has no bindings |
| 18 | `hl.dsp.reload_config()` | Reload the config from disk |
| 19 | `hl.dsp.exit()` | Restore hidden windows and exit MeguriWM |
| 20 | `hl.dsp.no_op()` | Do nothing (useful with `catchall`) |

`hl.dispatch(hl.dsp.window.drag())` / `hl.dispatch(hl.dsp.window.resize())` return `{ ok = false, code = "unavailable" }` (they only work bound to a mouse button). Dispatcher userdata cannot be called directly (`dsp()` is an error).

---

## 4. Userdata Handle Methods & Fields

### `HL.Keybind` (from `hl.bind`)
- **Methods**: `:set_enabled(bool)`, `:is_enabled()`, `:remove()`, `:unbind()` (alias of `:remove()`)
- **Read-only fields** (all return `nil` once removed): `enabled`, `has_description`, `description`, `display_key` (the key string as written), `submap` (`""` for default), `keycode` (`0` for mouse/catchall), `catchall`, `repeating`, `release`, `non_consuming`, `ignore_mods`, `submap_universal`, `mouse`

### `HL.WorkspaceRule` (from `hl.workspace_rule`) & `HL.WindowRule` (from `hl.window_rule`)
- **Methods**: `:set_enabled(bool)` *(strict boolean—non-boolean throws Lua error)*, `:is_enabled()`

### `HL.EventSubscription` (from `hl.on`)
- **Methods**: `:remove()`, `:is_active()`

### `HL.Timer` (from `hl.timer`)
- **Methods**: `:set_enabled(bool)`, `:is_enabled()`, `:set_timeout(ms)` *(integer `ms >= 1`; a non-integral number counts as `0` → error; restarts the timer from now)*

---

## 5. Query Functions (`hl.get_*`) & Selectors

### Functions
| Function | Arguments | Returns |
|---|---|---|
| `hl.get_active_window()` | none | `HL.Window` or `nil` |
| `hl.get_window(sel)` | `HL.Window` or window selector string | `HL.Window` or `nil` |
| `hl.get_windows([filter])` | optional `{ mapped?, floating?, monitor?, workspace?, class?, title?, tag? }` | array of `HL.Window` (`mapped` defaults to `true`; `class`/`title` in filter are **exact string equality**, NOT regex!) |
| `hl.get_last_window()` | none | Most recently focused mapped `HL.Window` other than active, or `nil` |
| `hl.get_urgent_window()` | none | Always `nil` |
| `hl.get_workspace(sel)` | `HL.Workspace` or workspace selector | `HL.Workspace` or `nil` |
| `hl.get_workspaces()` | none | array of existing `HL.Workspace` (numbered in order, then special) |
| `hl.get_workspace_windows(ws)` | `HL.Workspace` or workspace selector | array of mapped `HL.Window` on `ws` |
| `hl.get_active_workspace([mon])` | optional `HL.Monitor` or monitor selector (defaults to focused monitor) | `HL.Workspace` or `nil` |
| `hl.get_active_special_workspace([mon])` | optional monitor (defaults to focused monitor) | open special `HL.Workspace` or `nil` |
| `hl.get_last_workspace([mon])` | optional monitor (if given, history on that monitor only) | previous numbered `HL.Workspace` or `nil` |
| `hl.get_monitor(sel)` | `HL.Monitor` or monitor selector | `HL.Monitor` or `nil` |
| `hl.get_monitors([opts])` | optional `{ all = bool }` | array of `HL.Monitor` (main display first) |
| `hl.get_active_monitor()` | none | focused `HL.Monitor` or `nil` |
| `hl.get_monitor_at(x, y)` or `hl.get_monitor_at({ x = x, y = y })` | coordinates in global points | `HL.Monitor` containing or nearest to point, or `nil` |
| `hl.get_monitor_at_cursor()` | none | `HL.Monitor` at current cursor position, or `nil` |
| `hl.get_cursor_pos()` | none | `{ x = number, y = number }` or `nil` |
| `hl.get_loaded_plugins()` | none | `{}` |
| `hl.get_layers([filter])` / `hl.get_devices([filter])` | optional table | `{}` (emits `no effect` notice) |

### Selector Grammars
- **Window selector** (first mapped match): `"active"`, `"floating"`, `"tiled"`, `"class:<regex>"`, `"initialclass:<regex>"`, `"title:<regex>"`, `"initialtitle:<regex>"`, `"stableid:<hex>"`, `"address:0x<hex>"`, `"pid:<int>"`, or bare `"<regex>"` (matches `class`). Regexes are full-string matches (`negative:` is NOT special in selectors, only in `window_rule`).
- **Workspace selector** (in `get_workspace` / `get_workspace_windows`): `1`..`10`, `"+N"`, `"-N"`, `"r+N"`, `"r-N"`, `"r~N"`, `"special"`, `"special:<name>"`, `"previous"` / `"prev"`, `"previous_per_monitor"`, or an `HL.Workspace`.
- **Monitor selector** (in `get_monitor`, `hl.dsp`, `workspace_rule`): `"current"`, `"l"`, `"r"`, `"u"`/`"t"`, `"d"`/`"b"`, `"+N"`, `"-N"`, `0`-based index (number or string), `"desc:<name_prefix>"`, exact monitor name (`NSScreen.localizedName`), UUID (case-insensitive), or an `HL.Monitor`.

---

## 6. Live Query Object Fields

All objects are read-only (`obj.x = 1` records a config error) and support `==` and `tostring`. Expired objects return `nil` for all fields.

### `HL.Window`
| Field | Type | Notes |
|---|---|---|
| `address` | string | `"0x<hex>"` window ID |
| `stable_id` | string | `"<hex>"` window ID (without `0x`) |
| `class`, `initial_class` | string | macOS bundle ID (or app name); `initial_class` is the same value as `class` |
| `title`, `initial_title` | string | Current window title. In `HL.Window` queries `initial_title` returns the **same value as `title`** (unlike `hl.window_rule`'s `match.initial_title`, which holds the title when the window was first managed) |
| `pid` | integer | Owning process PID |
| `mapped`, `visible` | bool | `true` if managed in current Space and not minimized/hidden |
| `hidden` | bool | `not mapped` |
| `floating` | bool | `true` if floating |
| `pinned` | bool | `true` if pinned |
| `active` | bool | `true` if currently focused |
| `at` | `{ x, y }` | Integer points (layout target for tiles; restore pos for parked windows) |
| `size` | `{ x, y }` | Integer points (`x` = width, `y` = height) |
| `workspace` | `HL.Workspace` \| `nil` | Owning workspace |
| `monitor` | `HL.Monitor` \| `nil` | Owning monitor |
| `focus_history_id` | integer | `0` = most recent, `-1` if untracked |
| `fullscreen`, `fullscreen_client` | integer | `2` if macOS native fullscreen, else `0` |
| `layout` | `{ name = "dwindle" }` \| `nil` | `{ name = "dwindle" }` for mapped tiles, `nil` for floating/unmapped |
| `accepts_input` | bool | Always `true` |
| `tags` | table | Always `{}` |
| `content_type` | string | Always `"none"` |
| `fullscreen_handler` | string | Always `"default"` |
| `xwayland`, `pin_fullscreened`, `allowed_over_fullscreen`, `inhibiting_idle`, `tearing_hint` | bool | Always `false` |

### `HL.Workspace`
| Field / Method | Type | Notes |
|---|---|---|
| `name`, `addressable_name` | string | `"1"`..`"10"` or `"special:<name>"` |
| `id` | integer \| `nil` | `1`..`10` for numbered workspaces, `nil` for special workspaces |
| `monitor` | `HL.Monitor` \| `nil` | Monitor owning this workspace |
| `windows` | integer | Count of mapped windows on this workspace |
| `is_empty` | bool | `windows == 0` |
| `visible`, `active` | bool | `true` if currently shown on its monitor |
| `special` | bool | `true` for special workspaces |
| `tiled_layout` | string | Always `"dwindle"` |
| `last_window` | `HL.Window` \| `nil` | Most recently focused window on this workspace |
| `has_fullscreen` | bool | Whether any mapped window has native fullscreen |
| `fullscreen_mode` | integer | `2` if `has_fullscreen`, else `0` |
| `fullscreen_window` | `HL.Window` \| `nil` | Fullscreen window if any |
| `has_urgent`, `is_persistent` | bool | Always `false` |
| `groups` | integer | Always `0` |
| `:get_windows()` | method → array | Returns all `HL.Window` belonging to this workspace (including unmapped) |
| `:get_groups()` | method → `{}` | Always empty |

### `HL.Monitor`
| Field / Method | Type | Notes |
|---|---|---|
| `id` | integer | `0`-based index (main display is `0`; `-1` inside `monitor.removed`) |
| `name`, `description` | string | macOS `NSScreen.localizedName` (e.g., `"Built-in Retina Display"`, `"DELL S3422DWG"`) |
| `serial` | string | Hardware serial string (or `""`) |
| `x`, `y` | integer | Global origin in points |
| `position` | `{ x, y }` | Global origin in points |
| `width`, `height` | integer | Current mode pixels |
| `size` | `{ width, height }` | Current mode pixels |
| `mode` | `{ width, height, refresh_rate }` | Logical size in **points** + refresh rate (Hz) |
| `available_modes` | array | Single-element array with current pixel mode + `preferred = true` |
| `scale` | number | Backing scale factor (e.g. `2.0` on Retina) |
| `refresh_rate` | number | Hz |
| `physical_width`, `physical_height` | integer | Physical panel size in mm |
| `transform` | integer | Rotation (`0`=0°, `1`=90°, `2`=180°, `3`=270°) |
| `active_workspace` | `HL.Workspace` \| `nil` | Currently shown numbered workspace |
| `active_special_workspace` | `HL.Workspace` \| `nil` | Currently open special workspace, or `nil` |
| `focused` | bool | `true` if this is the focused monitor |
| `reserved` | `{ top, right, bottom, left }` | Menu bar & Dock insets in points |
| `dpms_status`, `enabled` | bool | Always `true` |
| `vrr_active`, `is_mirror` | bool | Always `false` |
| `mirrors` | table | Always `{}` |
| `cm` | string | Always `"srgb"` |
| `hardware_details` | table | `{ backend = "macos", hdr = false, chroma = false, bt2020 = false, vrr_capable = false }` |
| `:set_workspace()`, `:set_special_workspace()` | method | No-op (emits `no effect` notice); use `hl.dispatch(hl.dsp.focus(...))` instead |

---

## 7. Events (`hl.on`)

### All 16 Firing Events
| Event | Callback Arguments | Notes |
|---|---|---|
| `"hyprland.start"` | `()` | Fires once after core attaches and completes initial layout. Queries work here. |
| `"hyprland.shutdown"` | `()` | Fires when exiting via `hl.dsp.exit()`. |
| `"config.reloaded"` | `()` | Fires after initial load and after every reload. |
| `"config.unload"` | `()` | Fires right before discarding the current config on reload or exit. |
| `"keybinds.submap"` | `(name)` | `name` is submap string (`""` when reset to default). |
| `"monitor.focused"` | `(monitor)` | Active display changed (also fires on initial focus at startup). |
| `"monitor.added"` | `(monitor)` | Managed display attached. |
| `"monitor.removed"` | `(monitor)` | Managed display detached. Previous `name`/`id` (`-1`) readable only inside callback (`serial`/`refresh_rate`/`physical_*` are `""`/`0`). |
| `"window.open"` | `(window)` | New managed window opened (not fired for windows already open at startup). |
| `"window.close"` | `(window)` | Managed window closed or left management. Last `class`/`title`/etc. readable only inside callback. |
| `"window.minimize"` | `(window, minimized)` | `true` on minimize, app hide (`Cmd+H`), other Space, or native fullscreen (`window.fullscreen == 2`); `false` on restore. |
| `"window.move_to_workspace"` | `(window, workspace)` | Window moved to another workspace. |
| `"window.pin"` | `(window)` | Window's pinned state changed. |
| `"window.active"` | `(window_or_nil, reason)` | Focused managed window changed (`nil` during popups/sheets or empty monitor). `reason`: `1` = follow_mouse, `0` = other. |
| `"workspace.active"` | `(workspace)` | Shown numbered workspace changed on **any** monitor. |
| `"workspace.special_active"` | `(workspace_or_nil, monitor)` | Special workspace opened (`workspace`) or closed (`nil`) on `monitor`. |

### Quiet Events (Parsed, Emit `no effect` Notice, Never Fire)
`window.open_early`, `window.destroy`, `window.kill`, `window.urgent`, `window.title`, `window.class`, `window.fullscreen`, `window.update_state`, `window.update_rules`, `window.bell`, `layer.opened`, `layer.closed`, `monitor.layout_changed`, `workspace.created`, `workspace.created_early`, `workspace.removed`, `workspace.move_to_monitor`, `config.props_refreshed`, `screenshare.state`, `input.keyboard.key`.

---

## 8. Unsupported `hl.dsp.*` Dispatchers (Left Out If Bound)

All 53 Hyprland dispatchers exist on `hl.dsp`, but the following 38 are **not supported** in MeguriWM (binding them leaves the binding out with a notice; calling via `hl.dispatch` returns `{ ok = false, code = "unavailable" }`):

- Global: `exec_raw`, `pass`, `send_shortcut`, `send_key_state`, `layout`, `dpms`, `event`, `global`, `force_renderer_reload`, `force_idle`, `release_input_capture`
- Window: `window.close`, `window.kill`, `window.signal`, `window.fullscreen`, `window.fullscreen_state`, `window.pseudo`, `window.center`, `window.cycle_next`, `window.tag`, `window.clear_tags`, `window.toggle_swallow`, `window.bring_to_top`, `window.alter_zorder`, `window.set_prop`, `window.deny_from_group`
- Workspace: `workspace.rename`, `workspace.change_id`, `workspace.show`
- Group: `group.toggle`, `group.next`, `group.prev`, `group.active`, `group.move_window`, `group.lock`, `group.lock_active`
- Cursor: `cursor.move`, `cursor.move_to_corner`
- Unsupported arguments on active dispatchers: `window = ...` selectors, `focus({ window | last | urgent_or_last })`, `window.move({ x, y })`, `window.move({ into_group | ... })`, `window.swap({ target | with | other | next | prev })`, `window.resize({ x, y })` without `relative = true`, workspace selectors `> 10` or `e+1`/`m~1`/`name:*`.
