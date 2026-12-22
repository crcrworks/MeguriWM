# MeguriWM Rules & Expression Syntax Reference

## Contents
1. [Workspace Rule Filter Grammar (`hl.workspace_rule`)](#1-workspace-rule-filter-grammar-hlworkspace_rule) — forms, statements, fields, precedence
2. [Window Rule Reference (`hl.window_rule`)](#2-window-rule-reference-hlwindow_rule) — matchers, effects, precedence & named rules
3. [muParser Expression Reference](#3-muparser-expression-reference-for-size-and-move) — variables, constants, operators, functions

---

## 1. Workspace Rule Filter Grammar (`hl.workspace_rule`)

The `workspace` field is a string matching one of these forms:

| Form | Example | Matches |
|---|---|---|
| Empty string | `""` | Every workspace |
| Number | `"3"`, `"0x3"` | Workspace with that positive number (`1`..`10` exist in MeguriWM) |
| Special | `"special"` | `special:special` only |
| Named special | `"special:term"` | `special:term` (`special:` with empty name is an error) |
| Statements (space-separated, all must hold) | `"m[desc:DELL] w[tv1] s[false]"` | Workspaces satisfying every statement |

### Statement Types

| Statement | Grammar | MeguriWM Semantics |
|---|---|---|
| Range | `r[A-B]` (`1 <= A <= B`) | Numbered workspaces in `[A, B]`. Never matches special workspaces. |
| Special | `s[bool]` (`true`/`yes`/`on`/`1` or `false`/`no`/`off`/`0`) | Whether workspace is a special workspace. |
| Window count | `w[<flags><N>]` or `w[<flags><A>-<B>]` | Counts managed windows on the workspace (including hidden workspaces; excluding minimized/hidden/other-Space). Flags (optional, no duplicates, `t` and `f` mutually exclusive): `t` = tiled only, `f` = floating only, `p` = pinned only (always floating, so `tp` = 0), `v` = visible (same as total here), `g` = groups. Note: single count `0` is allowed (`w[0]`), range `A-B` requires `1 <= A <= B`. |
| Monitor | `m[<selector>]` | Workspace's current monitor matches selector (`desc:<prefix>`, exact name, UUID, 0-based index, `current`, `l`/`r`/`u`/`d`, `+N`/`-N`). Relative/directional selectors are evaluated from the focused monitor. |
| Name | `n[s:<prefix>]`, `n[e:<suffix>]`, `n[bool]` | Numbered workspace names are `"1"`..`"10"`; special workspace names are `"special:<name>"`. `n[s:special:]` matches all special workspaces. MeguriWM has no named regular workspaces, so `n[false]` is always true and `n[true]` is always false. |
| Fullscreen | `f[-1\|0\|1\|2]` | MeguriWM does not manage native fullscreen windows, so `f[-1]` is always true and `f[0..2]` is always false. |

### Active vs No-Effect Fields in `hl.workspace_rule`
- **Active**: `workspace` (required), `enabled` (bool, default `true`), `gaps_in` (Gap), `gaps_out` (Gap), `animation` (style string), `monitor` (string; works only when `workspace` is `"1"`..`"10"` or `"special:<name>"`), `default` (bool; requires `monitor`), `no_shadow` (bool; see below), `layout` (`"dwindle"` or `"scrolling"`; see below).
- **No effect (validated + notice)**: `persistent`, `float_gaps`, `border_size`, `no_border`, `no_rounding`, `decorate`, `default_name`, `layout_opts`, `on_created_empty` (also deprecated).
- **Unknown fields**: error.

### `layout` on Workspace Rules
- Sets a workspace's layout to `"dwindle"` or `"scrolling"` (overriding `general.layout`).
- Any other layout name emits a `no effect` notice and is ignored.
- Requires a **static** workspace filter so windows opening/closing cannot switch a workspace's layout mid-session: `""`, a number (`"1"`..`"10"`), `name:...`, `special` / `special:<name>`, or statements using only `r[...]` and `n[...]`. Pairing `layout` with a dynamic statement (`w[...]`, `m[...]`, `s[...]`, `f[...]`) is a **config error**.

### `no_shadow` on Workspace Rules
- Among enabled workspace rules that set `no_shadow` and match the window's workspace, the **last one (creation order) decides**.
- `no_shadow = true` removes shadows from windows on matching workspaces.
- `no_shadow = false` restores shadows: it overrides an **earlier** matching workspace rule's `no_shadow = true` (e.g. `r[1-3]` → `true`, then `"2"` → `false` gives shadows on 2 but not on 1 and 3).
- Neither value can turn shadows on when `decoration.shadow.enabled = false`. A window rule's `no_shadow` wins over workspace rules (see Section 2).

### Rule Precedence & Merging
- All matching enabled rules are applied in **creation order**; later rules win per field.
- Calling `hl.workspace_rule` with the **exact same `workspace` string** as an existing enabled rule merges the new fields into that rule and returns the same handle.

---

## 2. Window Rule Reference (`hl.window_rule`)

```lua
local rule = hl.window_rule({
    name = "optional-rule-name", -- optional; same name merges into prior rule
    enabled = true,              -- optional; default true
    match = {
        class = [[^com\.apple\.calculator$]],
        title = [[negative:^Preferences$]],
        workspace = "r[1-5]",
    },
    -- Static effects (run once when window is first managed):
    float = true,
    size = { "monitor_w*0.5", "monitor_h*0.6" },
    center = true,
    -- Dynamic effects (re-evaluated live):
    no_shadow = true,
    dim_around = true,
    border_color = "#f9e2af",
})
```

### Match Properties
- **Active**:
  - `class`, `initial_class`: Rust `regex` full-string match on bundle ID (or app name). Prefix `negative:` to invert. `(?i)` works for case-insensitive matching.
  - `title`, `initial_title`: full-string regex on window title. For static rules, both see the title at first management. For dynamic effects (`no_shadow`, `dim_around`, `border_size`, `border_color`), `match.title` matches the **live** title and `match.initial_title` matches the title the window had when **first managed**. (Not to be confused with `HL.Window` queries, where `w.initial_title` simply returns the current `w.title`.)
  - `float`: bool (`true` for windows macOS marks non-resizable/panel/dialog on first manage; live for dynamic effects).
  - `pin`: bool (`false` on first manage; live for dynamic effects).
  - `focus`: bool (`false` on first manage; live for dynamic effects).
  - `group`: bool (whether the window is in a group; `false` on first manage).
  - `workspace`: workspace filter string (same grammar as Section 1). Evaluated against the workspace the window would enter (before the rule's `workspace` effect) for static rules, or current workspace for dynamic effects.
- **No-effect matchers (notice)**: `xwayland`, `content`, `xdg_tag`, `tag`, `modal`, `fullscreen`, `fullscreen_state_internal`, `fullscreen_state_client`, `namespace`.
- Empty `match` table matches **nothing**.

### Effects
| Field | Kind | Values & Behavior |
|---|---|---|
| `float` | Static (bool) | `true` floats the window; `false` forces tiling even for normally-floating windows |
| `tile` | Static (bool) | Inverse of `float` (`tile = true` == `float = false`) |
| `workspace` | Static (string) | `"1"`..`"10"`, `"+N"`, `"-N"`, `"r+N"`, `"r-N"`, `"r~N"` (same selectors as the `hl.dsp` workspace dispatchers), `"special"`, `"special:<name>"`; append `" silent"` to avoid switching focus/view; `"unset"` or `""` cancels an earlier rule's `workspace` |
| `pin` | Static (bool) | Pins the window if floating (no-op on tiles) |
| `size` | Static (ExprVec2) | `"W H"` or `{ W, H }` (numbers or muParser expressions). Applies first, keeping top-left. `""` cancels earlier `size` |
| `move` | Static (ExprVec2) | `"X Y"` or `{ X, Y }`. Origin `(0, 0)` is top-left of the monitor's **visible frame** (below menu bar / outside Dock). Runs after `size`. `""` cancels earlier `move`/`center` |
| `center` | Static (bool) | Centers window within monitor's visible frame (after `size`). `false` cancels earlier `move`/`center` |
| `group` | Static (string) | Hyprland's words, in any order: `set` (opens as a group of its own), `new` (`set` + `barred`), `lock`, `always` after `set` or `lock` (for the window's life), `barred` (does not join the focused group), `deny` (never joins one), `invade` (joins a locked group), `override`, `unset`. `group = true` is an error |
| `scrolling_width` | Static (float or `""`) | Initial column width proportion on a scrolling workspace (clamped to `0.05..=1.0`); `""` cancels an earlier rule's `scrolling_width` |
| `no_shadow` | Dynamic (bool) | `true` removes shadow; `false` keeps shadow (overrides workspace rule `no_shadow = true`, unless `decoration.shadow.enabled = false`) |
| `dim_around` | Dynamic (bool) | `true` dims everything behind the matching window using `decoration.dim_around` opacity (never blurred); `false` overrides an earlier `dim_around = true` |
| `border_size` | Dynamic (int) | `0` (or `<= 0`) hides the window's border — the border overlay is hidden entirely, so `decoration.glow` inner glow is not drawn for that window either; any value `> 0` restores it (using `general.border_size` width — custom widths `> 0` emit a `no effect` notice) |
| `border_color` | Dynamic (color / gradient / legacy string) | Overrides border color/gradient (up to 10 stops per side): a single color or `{ colors = {...}, angle = n }` sets the active side (or inactive when the rule has `match = { focus = false }`). Legacy space-separated strings also work: `"<active> <inactive>"` for two single colors, or `"<c1> <c2> <N>deg <c3> <c4> <M>deg"` (colors up to the first `Ndeg` form the active gradient, the rest form the inactive gradient). `whole_monitor` emits a `no effect` notice |

All other Hyprland effects (`opacity`, `rounding`, `no_focus`, `no_anim`, `min_size`, `max_size`, `suppress_event`, etc.) are type-checked and emit a `no effect` notice.

### Rule Precedence & Lifecycle Notes
- Static rules run **only once** when a window is first managed (including windows already open at startup, except `workspace` does not switch the visible workspace during startup enumeration).
- Windows restored from `~/.local/state/meguriwm/session` skip static rules to preserve their saved workspace and tree position.
- Matching rules apply in creation order; later rules win. Within a single table, do not rely on order between conflicting keys (e.g., don't put both `move` and `center` in the same call).
- Re-calling `hl.window_rule` with the same non-empty `name` updates that rule **in place** (replaces match props of the same kind, appends effects, and sets `enabled` from the new call — default `true`, so it re-enables unless `enabled = false`). The rule **keeps its original creation position**: rules created after it still win over it, and it still wins over rules created before it (and over workspace rules for `no_shadow`).

---

## 3. muParser Expression Reference (for `size` and `move`)

Both `size` and `move` accept either:
- Table of 2 numbers/strings (recommended whenever expressions contain spaces): `{ "monitor_w - window_w - 20", "monitor_h * 0.1" }`
- Single string split at the **first whitespace** (so the X expression MUST NOT contain spaces): `"monitor_w*0.5 monitor_h - 100"`

### Variables (all in points, relative to monitor's visible frame)
- `monitor_w`, `monitor_h` — visible frame width and height (excluding menu bar & Dock)
- `window_w`, `window_h` — window width and height (in `move`, reflects the new size set by `size`)
- `window_x`, `window_y` — window origin relative to visible frame top-left
- `cursor_x`, `cursor_y` — pointer position relative to visible frame top-left (falls back to visible frame center)

### Constants
- `_pi` (`3.141592653589793...`)
- `_e` (`2.718281828459045...`)

### Operators (lowest to highest precedence)
1. Ternary: `cond ? a : b` (right-associative; non-zero is true)
2. Logical OR: `||`
3. Logical AND: `&&`
4. Comparisons: `<`, `<=`, `>`, `>=`, `==`, `!=` (return `1` or `0`)
5. Addition / subtraction: `+`, `-`
6. Multiplication / division: `*`, `/`
7. Unary: `-`, `+`
8. Power: `^` (right-associative, binds tighter than unary `-`: `-2^2 == -4`)

*(Note: unary `!` is NOT supported; use `x == 0` instead.)*

### Functions
- 1-arg math: `abs`, `sqrt`, `exp`, `ln`, `log` *(natural log, same as `ln`!)*, `log2`, `log10`, `sign`, `rint` *(`floor(x + 0.5)`)*
- 1-arg trig / hyperbolic: `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `sinh`, `cosh`, `tanh`, `asinh`, `acosh`, `atanh`
- Variadic (1+ args): `min(a, b, ...)`, `max(a, b, ...)`, `sum(a, b, ...)`, `avg(a, b, ...)`
