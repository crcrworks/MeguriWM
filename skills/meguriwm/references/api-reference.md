# MeguriWM Lua API Reference (`hl.*`)

Complete reference of the `hl` global table, dispatchers, keybinding options, userdata handles, query objects, events, and unsupported Hyprland APIs. Config keys, value formats, and animations are in [config-and-animations.md](config-and-animations.md).

## Table of Contents

1. [Top-Level `hl` Functions](#1-top-level-hl-functions)
2. [Keybindings: `hl.bind` Options & Submaps](#2-keybindings-hlbind-options--submaps)
3. [All 16 Active Dispatchers (21 Usage Forms)](#3-all-16-active-dispatchers-21-usage-forms)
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
| `hl.exec_cmd(cmd, [rules])` | Active | Launches `/bin/sh -c <cmd>` detached in its own process group. Passes `MEGURIWM_SOCKET` pointing to the running IPC socket (unless overridden by `hl.env`). (`rules` emits no-effect notice; skipped in `config check`.) |
| `hl.workspace_rule(spec)` | Active | Registers/merges workspace rule. Returns `HL.WorkspaceRule`. |
| `hl.window_rule(spec)` | Active | Registers/merges window rule. Returns `HL.WindowRule`. |
| `hl.notification.create(opts)` | Active | Shows a HUD toast at top-right of the focused display (click-through, survives config reloads, max 64 kept; no-op visually in `config check`). `opts`: `text` (string; missing logs error and creates empty toast), `duration` / `timeout` / `time` (required ms `>= 0`, first numeric key; `0` acts as `1 ms`), `icon` (`0`..`6` or case-insensitive name: `0` `"warning"`/`"warn"`, `1` `"info"`, `2` `"hint"`, `3` `"error"`/`"err"`, `4` `"confused"`/`"question"`, `5` `"ok"`, `6` `"none"` default), `color` (`0xAARRGGBB` int or color string; `0`/omitted = icon's default color), `font_size` (number `> 0`, default `13`). Returns weak `HL.Notification` handle (or `nil` on error). |
| `hl.notification.get()` | Active | Returns array of live `HL.Notification` handles currently showing, oldest first. |
| `hl.get_scrolling_offset()` | Active | Returns the camera position (`camera_x`, `0` on an empty tape) of the frontmost workspace (open special workspace first) on the focused display if its layout is `"scrolling"`, else `nil`. |
| `hl.set_scrolling_offset(n)` | Active | Moves that scrolling tape's camera to `n` (works even while `inhibit_scroll` is active, and allows negative values) and returns `true`; invalidates the query snapshot cache. Returns `false` if no scrolling tape, empty tape, non-numeric argument, or non-finite number (non-finite also logs an error). |
| `hl.version()` | Active | Returns `"0.57.0"`. |
| `hl.get_*` (20 functions) | Active* | See Section 5. (`get_layers` and `get_devices` emit no-effect notice and return `{}`.) |
| `hl.gesture`, `hl.layer_rule`, `hl.monitor`, `hl.device`, `hl.permission` | No-op | Emit `no effect` notice; return inert handle whose methods are no-ops. |
| `hl.is_key_down`, `hl.exec_scheduled_prop_refresh_immediately`, `hl.clear_crashed_lockscreen`, `hl.layout.register`, `hl.plugin.load`, `hl.plugin.unload` | No-op | Emit `no effect` notice; return `nil`. |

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

## 3. All 24 Active Dispatchers (29 Usage Forms)

Always **call** the factory (`hl.dsp.focus({...})`, not `hl.dsp.focus`). Actions target the focused window. Directions: `"left"`/`"l"`, `"right"`/`"r"`, `"up"`/`"u"`/`"t"`, `"down"`/`"d"`/`"b"`.

| # | Dispatcher | Arguments & Behavior |
|---|---|---|
| 1 | `hl.dsp.focus({ direction = dir })` | Focus the neighbor window in `dir` (may cross displays; see `binds.window_direction_monitor_fallback`). On scrolling workspaces, behaves like `layout("focus l/r/u/d")` |
| 2 | `hl.dsp.focus({ workspace = ws, on_current_monitor = bool })` | Switch workspace (`1`..`10`, `"+N"`, `"-N"`, `"r+N"`, `"r-N"`, `"r~N"`, `"special"`, `"special:<name>"`, or `HL.Workspace`). `on_current_monitor = true` brings it to the focused display |
| 3 | `hl.dsp.focus({ monitor = mon })` | Focus a display (monitor selector or `HL.Monitor`) |
| 4 | `hl.dsp.window.swap({ direction = dir })` | Swap the focused tile with its neighbor in `dir` (on scrolling workspaces: swaps with adjacent column's active window or vertically within the column) |
| 5 | `hl.dsp.window.move({ direction = dir })` | Move the focused window in `dir` (crosses to the adjacent display at the edge; `group_aware = true` moves into a group there, or out of its own group, as `movewindoworgroup`). On scrolling workspaces (Niri style): left/right moves a single-window column or expels from a multi-window column; up/down reorders within the column |
| 6 | `hl.dsp.window.move({ workspace = ws, follow = bool })` | Move the focused window to `ws`; `follow` defaults to `true` (switch along), `false` moves silently |
| 7 | `hl.dsp.window.move({ monitor = mon, follow = bool })` | Move the focused window to `mon`'s shown workspace (`follow` defaults to `true`) |
| 8 | `hl.dsp.window.float({ action = act })` | `"toggle"` (default), `"enable"`/`"on"`, `"disable"`/`"off"` |
| 9 | `hl.dsp.window.pin({ action = act })` | Pin/unpin the focused **floating** window across workspaces (same `action` values) |
| 10 | `hl.dsp.window.resize({ x = dx, y = dy, relative = true })` | Resize the focused window by `dx`/`dy` pt (rounded; `relative = true` **required**). Dwindle tiles move their divider; scrolling columns grow by `dx` and rows in multi-window columns by `dy`; floating windows grow about their center |
| 11 | `hl.dsp.window.drag()` | Mouse drag-move; bind to **`mouse:0` or `mouse:1`** (conventionally `mouse:0`) |
| 12 | `hl.dsp.window.resize()` | Mouse drag-resize (no `x`/`y`); bind to **`mouse:0` or `mouse:1`** (conventionally `mouse:1`) |
| 13 | `hl.dsp.layout(msg)` | Layout message (`layoutmsg`) for **dwindle** or **scrolling** workspaces (see sub-tables below). Master/monocle messages and non-`active` window selectors in `movetoroot` are left out; malformed or unknown messages are config errors |
| 14 | `hl.dsp.workspace.toggle_special(name)` | Toggle special workspace (`name` omitted/empty → `special:special`; `"magic"` → `special:magic`; `"special:foo"` → `special:special:foo`) |
| 15 | `hl.dsp.workspace.move({ workspace = ws?, monitor = mon })` | Move workspace `ws` (omitted = the focused display's shown one) to `mon` (`monitor` required) |
| 16 | `hl.dsp.workspace.swap_monitors({ monitor1 = m1, monitor2 = m2 })` | Swap the shown workspaces of two displays (both required) |
| 17 | `hl.dsp.exec_cmd(cmd)` | Spawn `/bin/sh -c <cmd>` detached in its own process group, with `MEGURIWM_SOCKET` and `hl.env` variables (a 2nd rules argument has no effect) |
| 18 | `hl.dsp.submap(name)` | Enter submap `name` (`"reset"` or `""` → default). Fails with `not_found` if the submap has no bindings |
| 19 | `hl.dsp.reload_config()` | Reload the config from disk |
| 20 | `hl.dsp.exit()` | Restore hidden windows and exit MeguriWM |
| 21 | `hl.dsp.no_op()` | Do nothing (useful with `catchall`) |
| 22 | `hl.dsp.window.move({ into_group = dir })`, `({ into_or_create_group = dir })` | Move the focused window into the group in `dir` (`into_or_create_group` makes a group of the window there when it is in none) |
| 23 | `hl.dsp.window.move({ out_of_group = true \| dir })` | Take the focused window out of its group (toward `dir` if given) |
| 24 | `hl.dsp.window.deny_from_group({ action = act })` | Deny the focused window's group from accepting new windows (`"on"`/`"enable"`/`"set"`, `"off"`/`"disable"`/`"unset"`, default toggle) |
| 25 | `hl.dsp.group.toggle()` | Make the focused window a group, or dissolve its group |
| 26 | `hl.dsp.group.next()`, `hl.dsp.group.prev()` | Show the next / previous member of the focused group |
| 27 | `hl.dsp.group.active({ index = n })` | Show member `n` (from 1; `0` or less for the last). `index` required |
| 28 | `hl.dsp.group.move_window({ forward = bool })` | Move the member showing one tab forward (default) or back |
| 29 | `hl.dsp.group.lock({ all = bool, action = act })` | Lock the focused group (`all = true`: every group). `act`: `"lock"`/`"on"`/`"enable"`/`"set"`, `"unlock"`/`"off"`/`"disable"`/`"unset"`, default toggle. `group.lock_active({ action })` is its deprecated form |

`hl.dispatch(hl.dsp.window.drag())` / `hl.dispatch(hl.dsp.window.resize())` return `{ ok = false, code = "unavailable" }` (they only work bound to a mouse button). Dispatcher userdata cannot be called directly (`dsp()` is an error).

### `hl.dsp.layout(msg)` — Dwindle Messages

Act only on dwindle workspaces (no-op on scrolling workspaces or a single tile, except `preselect`):

| Message | Effect |
|---|---|
| `"togglesplit"` | Flip parent split between horizontal and vertical (persists only when `dwindle.preserve_split`, `smart_split`, or `precise_mouse_move` is enabled) |
| `"swapsplit"` | Swap the two children of the parent split (keeps orientation and ratio) |
| `"rotatesplit [angle]"` | Rotate parent split clockwise (integer degrees, default `90`, truncated to 90° steps mod 360; `-90` → `270`) |
| `"preselect <dir>"` | Set next split direction on the workspace by case-sensitive first char (`u`/`t`, `d`/`b`, `l`, `r`; any other char clears preselect). Cleared after one insertion unless `dwindle.permanent_direction_override = true` |
| `"splitratio <val> [exact]"` | Adjust parent split ratio on Hyprland's `0.1..1.9` scale (`+0.2`/`-0.2`, or set directly if 3rd word starts with `exact`). Master-style `"splitratio exact 0.5"` is an error |
| `"movetoroot [active [unstable]]"` | Promote focused tile to direct child of root split (`unstable` places it on the opposite side, but requires `active` first — `"movetoroot unstable"` is parsed as a non-`active` window selector and left out as unsupported) |

### `hl.dsp.layout(msg)` — Scrolling Messages

Act only on scrolling workspaces (targets the focused tile's tape, or the focused monitor's frontmost workspace — open special first — if scrolling):

| Message | Effect |
|---|---|
| `"focus <target>"` | `l`/`r` adjacent column, `u`/`t`/`d`/`b` up/down in column, `first`/`begin`/`beginning`, `last`/`end`, or `col <N>` (1-based). Crosses monitors at tape edge (`binds.window_direction_monitor_fallback`), else wraps if `scrolling.wrap_focus = true` |
| `"move <arg>"` | `+col`/`-col` (focus adjacent column within the tape — unlike `focus r`/`l` it never crosses to another display; wraps at tape edges if `scrolling.wrap_focus = true`, otherwise stops), `±N` (move tape by `N` pt; `+N` shifts tape right / camera left), or `±Nw` (MeguriWM extension: multiples of `work` width) |
| `"colresize [all] <val>"` | Resize active column (or `all` columns): proportion (`0.5`), delta (`+0.1`/`-0.1`), points (`800px`, `+50px`/`-50px`), or `+conf`/`-conf` (cycle `scrolling.explicit_column_widths`). Fits active column after resize |
| `"rowresize <val>"` | Resize active window's height proportion (`0.05..0.95`) in a multi-window column; same value syntax as `colresize` |
| `"resetheight"` | Equalize heights of all windows in the active column |
| `"togglemax"` | Toggle active column between `work` width and its remembered width |
| `"fit <mode>"` | `active`, `all`, `toend`, `tobeg`, `visible` (fit those columns equally into `work`), or `expand` (expand active column into remaining free space without shrinking other visible columns) |
| `"swapcol <l\|r>"` | Swap active column with neighbor (wraps if `scrolling.wrap_swapcol = true`) |
| `"movecol <target>"` | Move active column to `l`/`r` (clamps at ends), `first`/`begin`, `last`/`end`, or `<N>` (1-based index) |
| `"movecoltoworkspace <ws> [silent]"` | Move entire active column (preserving width & row weights) to workspace `<ws>` |
| `"movecoltomonitor <mon> [silent]"` | Move entire active column to `<mon>`'s shown numbered workspace. Arguments are split on whitespace, so monitor names containing spaces cannot be passed — use an index, UUID, or relative spec (`l`/`r`/`+1` etc.) instead |
| `"promote"` | Extract active window from a multi-window column into a new column to the right with `scrolling.column_width` |
| `"expel [l\|r]"` | Extract active window from a multi-window column into a new column of the same width on side `l` or `r` (default `r`) |
| `"consume [l\|r]"` | Pull the first window from the adjacent column (`l` or `r`, default `r`) into the bottom of the active column without moving focus |
| `"consume_or_expel <l\|r\|prev\|next>"` | `expel` if active column has `>= 2` windows, else join the bottom of the adjacent column on that side |
| `"center"` | Center the active column in `work` |
| `"centervisible"` | Center the group of fully visible columns in `work` (falls back to `center`) |
| `"fit_into_view"` | Scroll just enough (`Fit`) to bring the active column fully into view |
| `"inhibit_scroll [mode]"` | Pause/resume automatic camera movement (`toggle` or omitted, `on`/`1`/`true`, `off`/`0`/`false`) |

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

### `HL.Notification` (from `hl.notification.create` / `hl.notification.get`)
- Weak reference to a HUD notification; notifications survive config reloads.
- **Control methods**: `:pause()`, `:resume()`, `:set_paused(bool)`, `:is_paused()`, `:dismiss()`, `:is_alive()`
- **Mutators** *(no-op once expired)*: `:set_text(str)`, `:set_timeout(ms)` *(number `>= 0`)*, `:set_color(col)` *(`0` sets transparent black, not icon default)*, `:set_icon(icon)` *(`0`..`6` or name)*, `:set_font_size(n)` *(number `> 0`)*
- **Getters** *(return `nil` once expired)*: `:get_text()`, `:get_timeout()` *(ms)*, `:get_color()` *(ARGB integer)*, `:get_icon()` *(`0`..`6`)*, `:get_font_size()`, `:get_elapsed()` *(ms, frozen while paused)*, `:get_elapsed_since_creation()` *(ms)*
- **Lifetime**: Two expired handles compare equal (`==`). A `:pause()` hold held by a handle is automatically released when that handle is garbage-collected (including after reload).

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
| `layout` | table \| `nil` | For mapped tiles: `{ name = "dwindle" }`, or on scrolling workspaces `{ name = "scrolling", column = { index = <0-based int>, width = <proportion of work>, windows = { HL.Window, ... } }, index_in_column = <0-based int> }`. `nil` for floating/unmapped windows |
| `accepts_input` | bool | Always `true` |
| `tags` | table | Always `{}` |
| `content_type` | string | Always `"none"` |
| `fullscreen_handler` | string | Always `"default"` |
| `xwayland`, `pin_fullscreened`, `allowed_over_fullscreen`, `inhibiting_idle`, `tearing_hint` | bool | Always `false` |
| `group` | `HL.Group` \| `nil` | The group it is in |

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
| `tiled_layout` | string | `"dwindle"` or `"scrolling"` (actual workspace layout, or the layout it will use when its first tile arrives) |
| `last_window` | `HL.Window` \| `nil` | Most recently focused window on this workspace |
| `has_fullscreen` | bool | Whether any mapped window has native fullscreen |
| `fullscreen_mode` | integer | `2` if `has_fullscreen`, else `0` |
| `fullscreen_window` | `HL.Window` \| `nil` | Fullscreen window if any |
| `has_urgent`, `is_persistent` | bool | Always `false` |
| `groups` | integer | Groups whose member showing is on this workspace |
| `:get_windows()` | method → array | Returns all `HL.Window` belonging to this workspace (including unmapped) |
| `:get_groups()` | method → array | Those groups as `HL.Group` |

### `HL.Group`
| Field / Method | Type | Notes |
|---|---|---|
| `locked` | bool | Locked itself (`group.lock({ all = true })` aside) |
| `denied` | bool | Its member showing is denied from groups |
| `size` | integer | Number of members |
| `current_index` | integer | Member showing, from 1 |
| `current` | `HL.Window` | Member showing |
| `members` | array | `HL.Window`s in tab order |
| `:add(window, index?)` | method | Add `window` (an `HL.Window`) at `index` (`1..size+1`; default last). Errors on a bad index or a denied group |
| `:remove(window \| index)` | method | Take a member out, by `HL.Window` or index (`1..size`) |

An `HL.Group` whose group is gone reads as `nil` fields and prints `HL.Group(expired)`.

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
| `reserved` | `{ top, right, bottom, left }` | Menu bar, Dock, and IPC bar reserve insets in points |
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

All 53 Hyprland dispatchers exist on `hl.dsp`, but the following 29 are **not supported** in MeguriWM (binding them leaves the binding out with a notice; calling via `hl.dispatch` returns `{ ok = false, code = "unavailable" }`):

- Global: `exec_raw`, `pass`, `send_shortcut`, `send_key_state`, `dpms`, `event`, `global`, `force_renderer_reload`, `force_idle`, `release_input_capture`
- Window: `window.close`, `window.kill`, `window.signal`, `window.fullscreen`, `window.fullscreen_state`, `window.pseudo`, `window.center`, `window.cycle_next`, `window.tag`, `window.clear_tags`, `window.toggle_swallow`, `window.bring_to_top`, `window.alter_zorder`, `window.set_prop`
- Workspace: `workspace.rename`, `workspace.change_id`, `workspace.show`
- Cursor: `cursor.move`, `cursor.move_to_corner`
- Unsupported arguments on active dispatchers: `window = ...` selectors, `focus({ window | last | urgent_or_last })`, `window.move({ x, y })`, `window.swap({ target | with | other | next | prev })`, `window.resize({ x, y })` without `relative = true`, `layout(...)` messages for master/monocle or `movetoroot` with a non-`active` window selector, workspace selectors `> 10` or `e+1`/`m~1`/`name:*`.
