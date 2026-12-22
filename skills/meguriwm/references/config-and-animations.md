# MeguriWM Config Options, Value Formats & Animations

Exact reference for `hl.config`, value formats, curves, the animation tree, live reconfiguration, and modular `require` layouts.

## Table of Contents

1. [All 125 Active `hl.config` Keys (+ 2 Conditional)](#1-all-125-active-hlconfig-keys--2-conditional)
2. [Color & Gap Value Formats](#2-color--gap-value-formats)
3. [Curves (`hl.curve`) & Animation Tree (`hl.animation`)](#3-curves-hlcurve--animation-tree-hlanimation)
4. [Live Reconfiguration vs Restart-Only & Reload Semantics](#4-live-reconfiguration-vs-restart-only--reload-semantics)
5. [Modular Config Layout (`require`)](#5-modular-config-layout-require)

---

## 1. All 125 Active `hl.config` Keys (+ 2 Conditional)

### Syntax

```lua
-- Nested tables
hl.config({ general = { gaps_in = 5, col = { active_border = "0xffffffff" } } })
-- Dotted keys (any depth may be dotted)
hl.config({ ["general.gaps_in"] = 5, general = { ["col.active_border"] = "#33ccff" } })
```

- Calls merge; later calls win. A key not in Hyprland's option table (or MeguriWM's `meguriwm.*` table) is an error (`unknown config key '...'`); a bad value is an error (`error setting '...': ...`) and the previous value stays. The other keys in the same call still apply.
- All 408 Hyprland 0.57.0 keys plus 18 MeguriWM-specific keys (`meguriwm.super`, 3 `meguriwm.resize.*` keys, 4 `meguriwm.mouse.*` keys and 10 `meguriwm.scrolling.*` keys) are accepted and validated. Setting a key outside the active keys below to a **non-default** value emits a `no effect in MeguriWM` notice.
- Type coercion (as Hyprland): **Bool** takes `true`/`false` or `0`/`1` (number or numeric string). **Int** takes integers, `true`/`false` (`1`/`0`), or a listed string name; floats like `5.0` and numeric strings like `"5"` are errors. **Float** takes numbers, numeric strings, or booleans.

### `hl.get_config(key)`

- Accepts dotted (`"general.gaps_in"`) or Hyprland colon (`"general:gaps_in"`) keys (each `:` is replaced by `.`).
- Unknown key → returns `nil, "unknown config key '<key>'"`. Non-string argument → logs an error and returns nothing.
- Return formats: Bool → `boolean`, Int → `integer` (names are returned as their number, e.g. `follow_mouse = "detached"` reads back `2`), Float → `number`, String → `string`, Gap → `{ top, right, bottom, left }`, Color/Gradient → `{ colors = { "0xAARRGGBB", ... }, angle = n }` (uppercase hex, e.g. `"0xFFFFFFFF"`).

### General, Gaps & Borders

| Key | Type | Default | Range / Values | Behavior |
|---|---|---|---|---|
| `general.gaps_in` | Gap | `5` | int or `{ top, right, bottom, left }` | Inner gap on each tile edge (adjacent tiles are `gaps_in` × 2 apart; on scrolling workspaces, column gap = `left + right`, row gap = `top + bottom`) |
| `general.gaps_out` | Gap | `20` | int or `{ top, right, bottom, left }` | Gap between tiles and the display's visible frame (below menu bar, outside Dock and IPC bar reserves) |
| `general.gaps_workspaces` | Int | `0` | `0..100` | Extra distance added to `slide`/`slidevert` workspace switches (not `slidefade*`) |
| `general.border_size` | Int | `1` | `0..20` | Border width in pt; `0` disables borders. **Restart required** to change |
| `general.col.active_border` | Gradient | `"0xffffffff"` | color, or `{ colors = {...}, angle = n }` | Focused window border. Supports up to **10 colors** and `angle` (degrees: `0` = left→right, `90` = top→bottom), blended in OkLab via Core Animation (CPU fallback uses first color only) |
| `general.col.inactive_border` | Gradient | `"0xff444444"` | same as above | Unfocused window border |
| `general.col.nogroup_border_active`, `general.col.nogroup_border` | Gradient | `"0xffff00ff"`, `"0xffffaaff"` | same as above | Border of a window denied from groups (`group = "deny"` window rule), focused and not |
| `general.layout` | String | `"dwindle"` | `"dwindle"` or `"scrolling"` | Default layout for workspaces without a `layout` workspace rule. Any other string emits a notice and falls back to `"dwindle"` |
| `general.no_focus_fallback` | Bool | `false` | | `true`: directional focus with no neighbor (and no display to cross to) does nothing instead of wrapping around from the display's opposite edge |

### Decoration (Opacity, Shadows, Dim, Blur & Inner Glow)

| Key | Type | Default | Range / Values | Behavior |
|---|---|---|---|---|
| `decoration.active_opacity` | Float | `1.0` | `0.0..1.0` | Alpha of the focused managed window (NaN → `1` with a notice) |
| `decoration.inactive_opacity` | Float | `1.0` | `0.0..1.0` | Alpha of unfocused managed windows; changes fade via the `fadeSwitch` leaf |
| `decoration.shadow.enabled` | Bool | `true` | | `false` removes macOS shadows from all managed windows (overrides `no_shadow = false` rules) |
| `decoration.dim_special` | Float | `0.2` | `0.0..1.0` | Dim overlay opacity behind open special workspaces (NaN → `0` with a notice); fades in/out using `specialWorkspaceIn`/`specialWorkspaceOut` durations |
| `decoration.dim_around` | Float | `0.4` | `0.0..1.0` | Dim overlay opacity behind windows matched by a `dim_around = true` window rule (NaN → `0` with a notice; never blurred) |
| `decoration.blur.special` | Bool | `false` | | `true` adds a backdrop blur under the `dim_special` overlay when `decoration.blur.enabled = true` |
| `decoration.blur.enabled` *(conditional)* | Bool | `true` | | Active (no notice) when `decoration.blur.special = true`; gates the special-workspace backdrop blur |
| `decoration.blur.size` *(conditional)* | Int | `8` | `0..100` | Active (no notice) when both `decoration.blur.special = true` and `decoration.blur.enabled = true`; blur radius under the special-workspace dim overlay |
| `decoration.glow.enabled` | Bool | `false` | | Inner glow along window edges (Hyprland 0.57 `CHyprInnerGlowDecoration`, Core Animation path only; applies live and on reload). Requires `general.border_size > 0` without `--no-borders` — with no border nothing (glow included) is drawn |
| `decoration.glow.range` | Int | `10` | `0..100` | Inward spread distance of the inner glow in pt |
| `decoration.glow.render_power` | Int | `3` | `1..4` | Falloff power of the inner glow |
| `decoration.glow.color` | Gradient | `"0xee33ccff"` | color (single color) | Active window inner glow color; multi-color gradients emit a notice and use the first color |
| `decoration.glow.color_inactive` | Gradient | `"-1"` *(unset)* | color (single color) | Inactive window inner glow color. When unset, inherits `decoration.glow.color`; setting it explicitly (even to `"0xffffffff"`) overrides it. Multi-color gradients emit a notice and use the first color |

### Animations

| Key | Type | Default | Behavior |
|---|---|---|---|
| `animations.enabled` | Bool | `true` | `false`: window moves, border fades, `borderangle` rotation, opacity fades, and workspace switches happen at once. Mouse drags still follow the pointer by transforms |
| `animations.workspace_wraparound` | Bool | `false` | Switching between the lowest and highest existing workspaces slides the reverse way |

### Dwindle Layout (`dwindle.*`)

| Key | Type | Default | Range / Values | Behavior |
|---|---|---|---|---|
| `dwindle.preserve_split` | Bool | `false` | | `true` preserves each split's orientation across relayouts instead of recalculating from box aspect ratio (`height * split_width_multiplier > width`) |
| `dwindle.smart_split` | Bool | `false` | | `true` inserts new windows on the side of the split box's 4 diagonal triangles containing the cursor (also preserves splits) |
| `dwindle.precise_mouse_move` | Bool | `false` | | `true` drops mouse-dragged tiles using cursor-quadrant placement like `smart_split` (also preserves splits) |
| `dwindle.split_width_multiplier` | Float | `1.0` | `0.1..3.0` | Multiplies box height when picking vertical vs horizontal split (higher = more vertical splits; NaN → `1` with notice) |
| `dwindle.force_split` | Int | `0` | `0..2` or `"follow_mouse"`(0), `"left"`(1), `"right"`(2) | New window side: `0` cursor side, `1` always first (left/top), `2` always second (right/bottom). Overridden by `preselect` and `smart_split` |
| `dwindle.default_split_ratio` | Float | `1.0` | `0.1..1.9` | Initial split ratio on Hyprland's `0.1..1.9` scale (`1.0` = 50/50; NaN → `1` with notice) |
| `dwindle.split_bias` | Int | `0` | `0..1` or `"directional"`(0), `"current"`(1) | `1` flips the ratio to `1 - ratio` when the new window enters the first side, so the original window keeps `default_split_ratio`'s share |
| `dwindle.use_active_for_splits` | Bool | `true` | | `false` splits the tile closest to the cursor instead of the active tile |
| `dwindle.permanent_direction_override` | Bool | `false` | | `true` keeps `preselect` direction active after inserting a window instead of clearing it |

### Scrolling Layout (`scrolling.*`, `gestures.scrolling.*`, `meguriwm.scrolling.*`)

Used on workspaces whose layout is `"scrolling"` (via `general.layout = "scrolling"` or `hl.workspace_rule({ workspace = ..., layout = "scrolling" })`).

#### Hyprland Scrolling & Gesture Keys

| Key | Type | Default | Range / Values | Behavior |
|---|---|---|---|---|
| `scrolling.column_width` | Float | `0.5` | `0.1..1.0` | Default width proportion of new columns (minimum 100 pt) |
| `scrolling.direction` | String | `"right"` | `"right"` | Only `"right"` is supported; any other value emits a notice and scrolls right |
| `scrolling.explicit_column_widths` | String | `"0.333, 0.5, 0.667, 1.0"` | comma-separated proportions or `<N>px` | Width presets cycled by `colresize +conf`/`-conf` (and `rowresize +conf`/`-conf`). Invalid entries emit a notice and fall back to defaults |
| `scrolling.focus_fit_method` | Int | `1` | `0..2` or `"center"`(0), `"fit"`(1), `"clamped_center"`(2) | Camera follow rule used **only when explicitly set** and `meguriwm.scrolling.focus_fit` is unset (otherwise MeguriWM defaults to `"on_overflow"`) |
| `scrolling.follow_focus` | Int | `1` | any int | Whether camera follows hover (`follow_mouse`) focus: `<= 0` never, `1` only when column shows at least `follow_min_visible` of its own width, `>= 2` always |
| `scrolling.follow_min_visible` | Float | `0.4` | `0.0..1.0` | Minimum visible fraction of the column's **own width** for `follow_focus = 1` |
| `scrolling.fullscreen_on_one_column` | Bool | `true` | | Expand a lone column to fill `work` width (remembers its configured width when a second column opens) |
| `scrolling.wrap_focus` | Bool | `true` | | `focus l`/`r` wraps around tape ends when no adjacent display exists |
| `scrolling.wrap_swapcol` | Bool | `true` | | `swapcol l`/`r` wraps around tape ends |
| `gestures.scrolling.move_snap_to_grid` | Bool | `true` | | Trackpad swipe release snaps to nearest column edge/center alignment (`false` coasts to projected position within tape bounds) |
| `gestures.scrolling.move_snap_cursor` | Bool | `true` | | After swipe lands, warp cursor into the active column if outside (respects `cursor.no_warps`) |

#### MeguriWM-Specific Scrolling Keys (`meguriwm.scrolling.*`)

These keys are MeguriWM extensions (errors in upstream Hyprland):

| Key | Type | Default | Range / Values | Behavior |
|---|---|---|---|---|
| `meguriwm.scrolling.focus_fit` | String | `"on_overflow"` | `"on_overflow"`, `"fit"`, `"center"`, `"clamped_center"` | Camera follow rule on active column change. Precedence: `meguriwm.scrolling.focus_fit` (if set) → `scrolling.focus_fit_method` (if set) → `"on_overflow"` (Niri default) |
| `meguriwm.scrolling.center_single_column` | Bool | `true` | | When `scrolling.fullscreen_on_one_column = false` and there is only one column, center it instead of left-aligning |
| `meguriwm.scrolling.restore_prev_on_close` | Bool | `true` | | Closing a newly opened right-hand column restores the previous column and camera position |
| `meguriwm.scrolling.respect_min_width` | Bool | `true` | | Prevent columns from shrinking below apps' minimum width (`AXMinimumSize` or observed refused resize) |
| `meguriwm.scrolling.trackpad_scroll` | Bool | `true` | | `SUPER` + 2-finger horizontal trackpad swipe scrolls the tape 1:1 (vertical swipes pass through) |
| `meguriwm.scrolling.trackpad_scroll_speed` | Float | `1.0` | `0.1..5.0` | Multiplier on trackpad swipe delta |
| `meguriwm.scrolling.trackpad_invert` | Bool | `false` | | Invert trackpad swipe direction (macOS already applies Natural Scrolling; does **not** affect mouse wheel) |
| `meguriwm.scrolling.wheel_scroll` | Bool | `true` | | `SUPER` + discrete mouse wheel notch steps one column left/right (`focus l`/`r`) |
| `meguriwm.scrolling.struts_left` | Int | `0` | `0..500` | Extra left inset in pt inside `work`, letting the adjacent left column peek in |
| `meguriwm.scrolling.struts_right` | Int | `0` | `0..500` | Extra right inset in pt inside `work`, letting the adjacent right column peek in |

### Input & Follow-Mouse

| Key | Type | Default | Values | Behavior |
|---|---|---|---|---|
| `input.follow_mouse` | Int | `1` | `0..3` or `"disabled"`(0), `"follow"`(1), `"detached"`(2), `"separate"`(3) | `1`: hover focuses the window under the pointer. `0`/`2`: no hover focus. `3` emits a notice (a click still focuses on macOS) |
| `input.follow_mouse_threshold` | Float | `0` | any (pt) | Pointer travel needed before hover focus (`follow_mouse = 1`) |
| `input.mouse_refocus` | Bool | `true` | | `false`: after a keyboard focus change, moving inside the same window does not pull focus back |
| `input.follow_mouse_shrink` | Int | `0` | `0..300` (pt) | Dead zone inset from unfocused window edges for hover focus |
| `input.float_switch_override_focus` | Int | `1` | `0..2` | With `follow_mouse` `0`/`2`: `1` focuses when crossing tile↔float, `2` also float↔float, `0` off |
| `input.special_fallthrough` | Bool | `false` | | Keep an open special workspace open when focusing windows beneath it |

### Special Workspaces, Multi-Monitor & Cursor Warp

| Key | Type | Default | Values | Behavior |
|---|---|---|---|---|
| `misc.close_special_on_empty` | Bool | `true` | | Close a special workspace when its last window leaves or closes |
| `binds.hide_special_on_workspace_change` | Bool | `false` | | Close the open special workspace when switching numbered workspaces |
| `misc.mouse_move_focuses_monitor` | Bool | `true` | | Pointer entering a display focuses it |
| `binds.window_direction_monitor_fallback` | Bool | `true` | | Directional focus/move may cross to the adjacent display |
| `binds.workspace_center_on` | Int | `1` | `0..1` | Cross-monitor workspace switch warps to `1` the window center, `0` the monitor center |
| `cursor.no_warps` | Bool | `false` | | Never warp the pointer on focus changes |
| `cursor.warp_on_change_workspace` | Int | `0` | `0..2` or `"disable"`, `"enable"`, `"force"` | Warp on same-monitor workspace switch (`2` ignores `cursor.no_warps`) |
| `cursor.warp_on_monitor_change` | Int | `-1` | `-1..2` or `"same_as_warp_on_change_workspace"`(-1), `"disable"`, `"enable"`, `"force"` | Warp on cross-monitor focus (`-1` inherits `warp_on_change_workspace`) |

### Groups (`group.*`)

Hyprland's window groups (tabs): a group shows one member at a time in its place. A window rule's `border_color` wins over these colours.

| Key | Type | Default | Behavior |
|---|---|---|---|
| `group.auto_group` | Bool | `true` | A window opening while a group is focused joins it |
| `group.insert_after_current` | Bool | `true` | A window joins right after the member showing, else at the end |
| `group.focus_removed_window` | Bool | `true` | `window.move({ out_of_group })` focuses the window taken out |
| `group.drag_into_group` | Int | `1` | `0` / `"disabled"`, `1` / `"enabled"`, `2` / `"only_into_groupbar"` |
| `group.merge_groups_on_drag`, `group.merge_groups_on_groupbar` | Bool | `true` | A group dragged onto another merges into it |
| `group.merge_floated_into_tiled_on_groupbar` | Bool | `false` | A floating group dropped on a tiled group's bar merges into it |
| `group.group_on_movetoworkspace` | Bool | `false` | A window moved to a workspace joins its only unlocked group |
| `group.col.border_active`, `group.col.border_inactive` | Gradient | `"0x66ffff00"`, `"0x66777700"` | Border of a group's members |
| `group.col.border_locked_active`, `group.col.border_locked_inactive` | Gradient | `"0x66775500"`, `"0x66ff5500"` | Border of a locked group's members (or of every group, after `group.lock({ all = true })`) |
| `group.groupbar.*` | | Hyprland's | All 35 groupbar keys (`enabled`, `height`, `stacked`, `gaps_in`, `gaps_out`, `keep_upper_gap`, `indicator_height`, `indicator_gap`, `render_titles`, `gradients`, `font_*`, `text_*`, `col.*`, `rounding*`, ...). `text_color_inactive`, `text_color_locked_active` and `text_color_locked_inactive` left unset take `text_color` |
| `binds.ignore_group_lock` | Bool | `false` | Windows join locked groups too |
| `binds.movefocus_cycles_groupfirst` | Bool | `false` | Directional focus goes through a group's members before leaving it |

### Misc & MeguriWM-Specific

| Key | Type | Default | Values | Behavior |
|---|---|---|---|---|
| `misc.disable_autoreload` | Bool | `false` | | `true` stops watching config files (takes effect live) |
| `meguriwm.super` | String | `"option"` | `"option"` or `"command"` (anything else is an error) | Which macOS modifier `SUPER` (and `WIN`/`LOGO`/`MOD4`/`META`) maps to; bindings are rebuilt live |
| `meguriwm.resize.scale` | Bool | `false` | | `true` shows a window being resized scaled while its app resizes it, instead of clipped at its own size (the way `--no-clip` shows it, without giving up viewport clips); takes effect live, resets windows being shown clipped |
| `meguriwm.resize.drag_outline` | Bool | `false` | | `true` shows only the borders where a resize drag has the windows, leaving the windows as they are until it ends (only with clipped resizes; same as `--drag-outline`) |
| `meguriwm.resize.live` | Bool | `false` | | `true` resizes the actual window through AX at every step of a resize drag: no scale, clip, stand-in or outline proxy. Wins over `scale` and `drag_outline`; takes effect live, dropping the proxies of a drag going on |
| `meguriwm.mouse.drag_title_bar` | Bool | `true` | | `true` lets a plain left drag on a tile's title-bar strip pick the tile up and re-tile it where dropped, like Option + left drag. Left off for apps that draw their own title bar |
| `meguriwm.mouse.title_bar_height` | Int | `28` | `0..` | Height in pt of the title-bar strip at the top of a tile; `0` disables the title-bar grab |
| `meguriwm.mouse.resize_on_border` | Bool | `true` | | `true` lets a plain left drag on a tile's frame edge (or the gap beside it) move that split. Edges with no split to move stay the app's |
| `meguriwm.mouse.border_grab_area` | Int | `6` | `0..` | How far outside a tile's frame in pt a plain left press still takes its edge; `0` means inside only |

---

## 2. Color & Gap Value Formats

### Colors (stored as ARGB)

| Form | Example | Meaning |
|---|---|---|
| `"#rgb"` | `"#ddd"` | Opaque, each digit doubled → `0xffdddddd` |
| `"#rrggbb"` | `"#33ccff"` | Opaque |
| `"#rrggbbaa"` | `"#33ccffee"` | **RGBA** → `0xee33ccff` |
| `"0xAARRGGBB"` / integer `0xAARRGGBB` | `"0xee33ccff"`, `0xee33ccff` | **ARGB** (alpha first) |
| `"rgb(RRGGBB)"` / `"rgb(r, g, b)"` | `"rgb(33ccff)"`, `"rgb(51, 204, 255)"` | Opaque; channels `0..255` |
| `"rgba(RRGGBBAA)"` / `"rgba(r, g, b, a)"` | `"rgba(33ccffee)"`, `"rgba(51, 204, 255, 0.93)"` | **RGBA**; `a` is `0.0..1.0` |
| decimal string | `"4279308561"` | ARGB as a decimal number |

> **Gotcha:** `0x` is **ARGB** (`0xAARRGGBB`), while `#rrggbbaa` and `rgba(RRGGBBAA)` are **RGBA**. `"0xff33ccff"` and `"#33ccffff"` are the same color. Bare hex without a prefix (`"ee1a1a1a"`), floats, and Hyprland's space-separated gradient strings (`"rgba(...) rgba(...) 45deg"`) are errors — use `{ colors = { ... }, angle = n }`.

### Gaps (CSS gap)

- A number for all four sides: `10` (floats truncate: `7.9` → `7`; numeric strings like `"5"` work).
- A side table: `{ top = 10, right = 20, bottom = 10, left = 20 }`. Omitted sides are `0`; a non-integral side (`2.5`) is `0`; positional `{ 5, 10 }` sets nothing (all `0`).
- Space-separated strings like `"5 10"` or `"5 10 5 10"` are **errors**.

---

## 3. Curves (`hl.curve`) & Animation Tree (`hl.animation`)

### `hl.curve(name, spec)`

Beziers and springs have separate name spaces. Built-ins:

| Kind | Name | Definition |
|---|---|---|
| Bezier | `"default"` | `{ { 0, 0.75 }, { 0.15, 1 } }` |
| Bezier | `"linear"` | `{ { 0, 0 }, { 1, 1 } }` |
| Spring | `"default"` | `stiffness = 250, damping = 25, mass = 1` |

```lua
hl.curve("easeOutQuint", { type = "bezier", points = { { 0.23, 1 }, { 0.32, 1 } } })
hl.curve("snappy", { type = "spring", stiffness = 400, damping = 32, mass = 1 })
```

- **Bezier**: `points` must be exactly two `{ x, y }` number pairs; every coordinate must be in `[-1, 2]`.
- **Spring**: `stiffness`, `damping` (alias `dampening`), and `mass` are all required, finite, and `> 0.5`.
- `type` must be `"bezier"` or `"spring"`. Redefining a name replaces it.

### `hl.animation({ leaf, enabled, speed, bezier | spring, style })`

```lua
hl.animation({ leaf = "global", enabled = true, speed = 8, bezier = "default" })
hl.animation({ leaf = "windowsMove", enabled = true, speed = 4, spring = "snappy" })
hl.animation({ leaf = "border", enabled = false })
hl.animation({ leaf = "workspaces", enabled = true, speed = 4, bezier = "easeOutQuint", style = "slidefade 20%" })
```

- `leaf` must be one of Hyprland's leaves (unknown → error). `enabled` is required (`true`/`false` or `0`/`1`).
- `enabled = false` needs nothing else.
- `enabled = true` requires `speed` in `(0, 100]`, in **units of 100 ms** (`speed = 4` → 400 ms), **even with `spring`** — a spring's duration ignores `speed` and runs until the spring settles.
- `enabled = true` requires `bezier` or `spring` naming an existing curve (`bezier` wins if both are given).
- An unset leaf inherits from its nearest set ancestor. `global` defaults to `enabled = true, speed = 8, bezier = "default"`.

### Active Animation Tree

```
global                        (default: enabled, speed 8, bezier "default")
├── windows
│   └── windowsMove           tile & floating moves/resizes
├── border                    active ↔ inactive border color/gradient fade
├── borderangle               border gradient rotation (default: disabled, speed 1; style "once" | "loop")
├── fade
│   └── fadeSwitch            active ↔ inactive opacity fade
└── workspaces
    ├── workspacesIn          incoming workspace of a switch
    ├── workspacesOut         outgoing workspace of a switch
    └── specialWorkspace
        ├── specialWorkspaceIn
        └── specialWorkspaceOut
```

These **13 nodes** never emit notices: `global`, `windows`, `windowsMove`, `border`, `borderangle`, `fade`, `fadeSwitch`, `workspaces`, `workspacesIn`, `workspacesOut`, `specialWorkspace`, `specialWorkspaceIn`, `specialWorkspaceOut`. Setting any other leaf (`windowsIn`, `windowsOut`, `layers*`, `fadeIn`, `fadeOut`, `fadeShadow`, `fadeGlow`, `fadeDim`, `fadePopups*`, `shadowangle`, `glowangle`, `zoomFactor`, `monitorAdded`, …) to a non-default value emits `the <leaf> animation` as a `no effect` notice.

### `borderangle` Rotation

- Requires `general.border_size > 0` without `--no-borders` — with no border nothing is drawn.
- Disabled by default (`enabled = false, speed = 1, bezier = "default"`).
- Rotates multi-color border gradients via Core Animation (`CAKeyframeAnimation` in WindowServer; Core Animation path only). One full 360° turn takes `speed × 100 ms`.
- Valid `style` values: `"loop"` (rotates continuously) or `"once"` (default when omitted/empty: rotates once when a window maps or gains focus, without restarting if already turning). Any other non-empty `style` on `borderangle` is an error.

### Workspace Switch `style`

Valid on `workspaces*` and `specialWorkspace*` leaves (and `hl.workspace_rule({ animation = ... })`):

```
<kind> [top|bottom|left|right] [N%]
kind = slide | slidevert | fade | slidefade | slidefadevert
```

| Kind | Motion |
|---|---|
| `slide` (default when `style` is empty) | Horizontal slide by display width + `general.gaps_workspaces` |
| `slidevert` | Vertical slide by display height + `general.gaps_workspaces` |
| `fade` | Alpha only, no movement (exactly `"fade"`; no direction or `%`) |
| `slidefade` | Horizontal slide **plus fade**, distance × `N%`; `gaps_workspaces` is **not** added |
| `slidefadevert` | Vertical slide plus fade; `gaps_workspaces` is **not** added |

- A direction must be the **second word** and fixes the axis too: `top`/`bottom` vertical, `left`/`right` horizontal (e.g. `"slide top"`).
- `N%` must be the **last word** and scales the slide distance (`"slidefade 20%"`, `"slidevert 30%"`, `"slide left 50%"`). Without it, 100%.
- Regular switches slide toward the higher number (reverse with `animations.workspace_wraparound` between lowest/highest). Special workspaces come in from and go out to the right by default.
- Any other style (e.g. `"popin"` on a workspace leaf) is an error.

### Border Color & Gradient Blending

- Multi-color border gradients (`{ colors = { ... }, angle = n }`, up to 10 stops) interpolate between stops in **OkLab** so transitions stay perceptually smooth without muddy midpoints.
- The `border` leaf fades active ↔ inactive colors/gradients in **OkLab** (alpha linearly; angles take the shortest rotational path).

---

## 4. Live Reconfiguration vs Restart-Only & Reload Semantics

### Live (no reload)

Called from a keybind callback, event callback, timer, or `hl.dispatch(fn)`, these apply to the running core at once without resetting Lua state:

- `hl.config(...)` (when a value actually changes), `hl.curve(...)`, `hl.animation(...)`
- `hl.bind(...)`, `hl.unbind(...)`, `Keybind:set_enabled(...)` / `:remove()`
- `hl.workspace_rule(...)`, `hl.window_rule(...)`, `rule:set_enabled(...)`
- `meguriwm.super` rebuilds bindings; `misc.disable_autoreload` starts/stops file watching.

### Full Reload

Triggered by auto-reload (kqueue, 100 ms debounce) or `hl.dsp.reload_config()`:

1. `config.unload` fires on the old Lua state.
2. A fresh Lua state loads the config from disk.
3. `config.reloaded` fires (also after a reload that failed and kept the old config).

### Restart-Only

A warning (`... take effect once MeguriWM restarts`) is printed when these change, live or on reload:

- `general.border_size` (any change, including to/from `0`).
- Turning animations on when MeguriWM was started with `--no-animations`. The CLI flags `--no-animations` and `--no-borders` always override the config; restart without the flag. (Started normally, toggling `animations.enabled` works live and on reload in both directions.)

### Fallback Rules

| Situation | Startup | Reload |
|---|---|---|
| File unreadable or Lua **syntax error** | Built-in config (errors reported) | **Previous config stays active** |
| Runtime/config **errors + 0 active bindings** | **Built-in config** | **Built-in config** |
| Errors but ≥ 1 active binding | Loaded config (everything registered before the error stays) | Loaded config |

While the built-in config stands in, the broken file(s) remain watched, so saving a fix reloads automatically.

---

## 5. Modular Config Layout (`require`)

### Path Rules

| Name form | Resolves to |
|---|---|
| `"./x"`, `"../x"` | Relative to the **main config file's directory** (not the requiring file) |
| `"~/x"` | Under `$HOME` |
| `"/x"` | Absolute path |
| Bare `"x"` / `"a.b"` | Standard Lua search on `package.path`, which starts with `<config_dir>/?.lua;<config_dir>/?/init.lua` |

- Explicit paths (`./`, `../`, `~/`, `/`) try the exact path, then `<path>.lua` (unless it already ends in `.lua`), then `<path>/init.lua`.
- Every loaded file is watched for auto-reload.
- A module with a syntax or runtime error records an error, returns `{}`, and loading continues. A **missing** module throws a Lua error (stops the requiring chunk). The original Lua `require` stays available as `__require`.

### Wildcards

- An explicit path containing `*`, `?`, or `[` is a glob: `require("./conf.d/*.lua")`.
- Matching **regular files** load in **sorted** order; the call returns an **array of their results** (`true` for a module returning `nil`). Results are cached in `package.loaded` under the pattern.
- The directory before the first wildcard is watched, so **adding a new file** there reloads the config.
- No matching regular file → Lua error (`module '<pattern>' not found: wildcard found no match` / `... found no regular file matches`), and the directory is not watched.

### Example

```
~/.config/meguriwm/
├── meguriwm.lua
├── appearance.lua
├── keybinds.lua
└── conf.d/
    ├── 10-workspaces.lua
    └── 20-windows.lua
```

```lua
-- meguriwm.lua
require("./appearance")         -- ./appearance.lua
local keys = require("./keybinds")
require("./conf.d/*.lua")       -- 10-workspaces.lua, then 20-windows.lua

hl.bind("SUPER + Return", hl.dsp.exec_cmd("open -na Ghostty"))
keys.setup()
```

```lua
-- keybinds.lua
local M = {}
function M.setup()
    for i = 1, 9 do
        hl.bind("SUPER + " .. i, hl.dsp.focus({ workspace = i }))
    end
end
return M
```

```lua
-- appearance.lua
hl.config({ general = { gaps_in = 4, gaps_out = 12, col = { active_border = "#33ccff" } } })
```
