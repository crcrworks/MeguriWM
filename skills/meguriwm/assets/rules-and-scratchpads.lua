-- Window Rules, Workspace Rules, muParser Placement & Named Scratchpads
-- Demonstrates:
--   * Matching macOS bundle IDs (`class`) and titles (`title`) with full-string regexes
--   * Inverted regexes (`negative:...`) and case-insensitive flags (`(?i)`)
--   * Static placement (applied once, on open): `float`, `tile`, `workspace` (+ `silent`),
--     `pin`, `size`, `move`, `center`, `scrolling_width`
--   * muParser math expressions (`monitor_w`, `monitor_h`, `window_w`, `window_h`, `cursor_x`, `min`, `max`, ternary)
--   * Dynamic rule effects (re-evaluated live): `no_shadow`, `dim_around`, `border_color`, `border_size = 0`
--   * Per-workspace `layout` (`"dwindle"` / `"scrolling"` on static filters)
--   * Named rule merging and runtime `:set_enabled(bool)`
--   * Multiple named special workspaces (scratchpads) + special workspace settings

local mod = "SUPER"

hl.config({
    general = {
        gaps_in = 6,
        gaps_out = 16,
    },
    decoration = {
        -- Keep shadows enabled globally so window_rule / workspace_rule `no_shadow` can override selectively
        shadow = { enabled = true },
    },
    misc = {
        -- Auto-close a special workspace when its last window closes or leaves
        close_special_on_empty = true,
    },
    binds = {
        -- Keep open scratchpad visible if you switch the numbered workspace underneath
        hide_special_on_workspace_change = false,
    },
    input = {
        -- false: clicking a window underneath closes the special workspace
        -- true:  allows interacting with windows underneath without closing the scratchpad
        special_fallthrough = false,
    },
})

--------------------------------------------------------------------------------
-- 1. Workspace Rules
--------------------------------------------------------------------------------

-- Smart gaps based on visible tiled window count (`w[tvN]`)
hl.workspace_rule({
    workspace = "w[tv1] s[false]",
    gaps_out = { top = 16, right = 240, bottom = 16, left = 240 },
})
hl.workspace_rule({
    workspace = "w[tv2] s[false]",
    gaps_out = { top = 16, right = 80, bottom = 16, left = 80 },
})

-- Workspace 3 uses scrolling layout (requires a static filter such as a number or r[...])
hl.workspace_rule({
    workspace = "3",
    layout = "scrolling",
})

-- Workspaces 8..10: zero inner gaps and no shadows (e.g. dense monitoring/media)
hl.workspace_rule({
    workspace = "r[8-10]",
    gaps_in = 0,
    gaps_out = 8,
    no_shadow = true,
})

-- All special workspaces: slide vertically from bottom and add larger padding
hl.workspace_rule({
    workspace = "s[true]",
    gaps_out = 40,
    animation = "slidefadevert 15%",
})

-- Override animation just for `special:notes` (later rule wins)
hl.workspace_rule({
    workspace = "special:notes",
    animation = "fade",
})

--------------------------------------------------------------------------------
-- 2. Window Rules: Floating, Centering & Forced Tiling
--------------------------------------------------------------------------------
-- `class` is the app's bundle ID. To find one:
--   osascript -e 'id of app "Safari"'
--   mdls -name kMDItemCFBundleIdentifier -raw /Applications/Safari.app
-- Static effects (float, tile, workspace, pin, size, move, center) apply once, when
-- MeguriWM first manages a window. Moving a window later never re-runs them.

-- Float small macOS utilities and center them in the display's visible frame
hl.window_rule({
    name = "apple-utilities",
    match = {
        class = [[^com\.apple\.(systempreferences|calculator|Dictionary|FontBook|archiveutility|DigitalColorMeter)$]],
    },
    float = true,
    center = true,
})

-- Float Password managers & auth prompts at a comfortable size and dim behind them
hl.window_rule({
    name = "password-managers",
    match = {
        class = [[^com\.(1password\.1password|bitwarden\.desktop)$]],
    },
    float = true,
    size = { "min(monitor_w * 0.55, 960)", "min(monitor_h * 0.65, 700)" },
    center = true,
    dim_around = true,
})

-- Force a normally-floating/non-standard app to tile instead
hl.window_rule({
    name = "force-tile-preview",
    match = {
        class = [[^com\.apple\.Preview$]],
    },
    tile = true, -- equivalent to float = false
})

--------------------------------------------------------------------------------
-- 3. Window Rules: muParser `size` & `move` Expressions
--------------------------------------------------------------------------------
-- Origin (0, 0) is the top-left of the monitor's visible frame (below menu bar / outside Dock).
-- `size` runs before `move`, so `move` sees the post-`size` `window_w` and `window_h`.
-- Prefer table syntax `{ exprX, exprY }` whenever expressions contain spaces.

-- Picture-in-Picture: pinned floating window in bottom-right corner
hl.window_rule({
    name = "pip-corner",
    match = {
        title = [[(?i)^picture[- ]in[- ]picture$]],
    },
    float = true,
    pin = true,
    size = { "monitor_w > 2000 ? 520 : monitor_w * 0.3", "monitor_w > 2000 ? 293 : monitor_h * 0.3" },
    move = { "monitor_w - window_w - 20", "monitor_h - window_h - 20" },
})

-- Quick-capture popup: open centered on the cursor, clamped inside the visible frame
hl.window_rule({
    name = "cursor-anchored-popup",
    match = {
        title = [[^Quick Capture$]],
    },
    float = true,
    size = { 560, 360 },
    move = {
        "max(16, min(cursor_x - window_w / 2, monitor_w - window_w - 16))",
        "max(16, min(cursor_y - window_h / 2, monitor_h - window_h - 16))",
    },
})

--------------------------------------------------------------------------------
-- 4. Window Rules: Workspace Routing & `negative:` Exclusions
--------------------------------------------------------------------------------

-- Send browsers to workspace 2 and switch to it
hl.window_rule({
    name = "browsers-to-ws2",
    match = {
        class = [[^com\.(apple\.Safari|google\.Chrome|brave\.Browser)$]],
        -- Exclude DevTools or PiP windows from being moved away
        title = [[negative:(?i)^(picture[- ]in[- ]picture|devtools.*)$]],
    },
    workspace = "2",
})

-- Send chat & music apps silently so they don't steal your active workspace
hl.window_rule({
    name = "chat-ws4-silent",
    match = { class = [[^com\.(tinyspeck\.slackmacgap|hnc\.Discord)$]] },
    workspace = "4 silent",
})
hl.window_rule({
    name = "music-ws9-silent",
    match = { class = [[^com\.(apple\.Music|spotify\.client)$]] },
    workspace = "9 silent",
})

--------------------------------------------------------------------------------
-- 5. Named Scratchpads (Special Workspaces)
--------------------------------------------------------------------------------

-- Terminal scratchpad: floating centered window on `special:term`
hl.window_rule({
    name = "scratch-term",
    match = {
        class = [[^com\.mitchellh\.ghostty$]],
        title = [[^scratch-term$]],
    },
    workspace = "special:term",
    float = true,
    size = { "monitor_w * 0.7", "monitor_h * 0.65" },
    center = true,
})

-- Notes scratchpad: every new Obsidian window opens in `special:notes` as a
-- floating right-side drawer.
-- `workspace` is an effect here. As a match (`match = { workspace = "special:notes" }`)
-- it would only catch windows opened while `special:notes` is already shown, and
-- SUPER + SHIFT + N moving an existing window there would not float or resize it.
hl.window_rule({
    name = "scratch-notes",
    match = { class = [[^md\.obsidian$]] },
    workspace = "special:notes",
    float = true,
    size = { "min(monitor_w * 0.45, 760)", "monitor_h - 64" },
    move = { "monitor_w - window_w - 24", "32" },
})

-- Named rule merging: a rule with an existing `name` adds to that rule in place.
-- `scratch-term` keeps its match and its position above, so this `no_shadow = false`
-- overrides workspace rules and earlier window rules, while a later matching window rule
-- would still win. `no-shadow-tiles` below matches only `float = false`, so it never
-- reaches this floating terminal.
hl.window_rule({
    name = "scratch-term",
    no_shadow = false,
})

--------------------------------------------------------------------------------
-- 6. Dynamic Window Rules (`no_shadow`, `border_color`, `border_size`)
--------------------------------------------------------------------------------

-- Remove shadows from all tiled windows (keeps shadows on floating windows for depth)
local tile_no_shadow = hl.window_rule({
    name = "no-shadow-tiles",
    match = { float = false },
    no_shadow = true,
})

-- Window rules rank above workspace rules: this overrides workspace 8..10's
-- `no_shadow = true` for focused floating windows.
hl.window_rule({
    name = "shadow-focused-float",
    match = { float = true, focus = true },
    no_shadow = false,
})

-- Highlight pinned windows with a warm active/inactive border pair (legacy two-color syntax)
hl.window_rule({
    name = "pinned-border-color",
    match = { pin = true },
    border_color = "#f9e2af #6c7086",
})

-- Hide the border completely on Picture-in-Picture windows (`border_size = 0`)
hl.window_rule({
    name = "pip-borderless",
    match = { title = [[(?i)^picture[- ]in[- ]picture$]] },
    border_size = 0,
})

-- On scrolling workspaces (like workspace 3), give browsers a 2/3-width initial column
hl.window_rule({
    name = "scrolling-browser-width",
    match = { class = [[^com\.(apple\.Safari|google\.Chrome|brave\.Browser)$]] },
    scrolling_width = 0.667,
})

--------------------------------------------------------------------------------
-- 7. Keybindings for Scratchpads & Rule Toggles
--------------------------------------------------------------------------------

for _, d in ipairs({ { "h", "left" }, { "j", "down" }, { "k", "up" }, { "l", "right" } }) do
    hl.bind(mod .. " + " .. d[1], hl.dsp.focus({ direction = d[2] }))
    hl.bind(mod .. " + SHIFT + " .. d[1], hl.dsp.window.swap({ direction = d[2] }))
end

for i = 1, 10 do
    local key = i % 10
    hl.bind(mod .. " + " .. key, hl.dsp.focus({ workspace = i }))
    hl.bind(mod .. " + SHIFT + " .. key, hl.dsp.window.move({ workspace = i }))
end

-- Toggle multiple named scratchpads
hl.bind(mod .. " + S", hl.dsp.workspace.toggle_special("magic"))
hl.bind(mod .. " + SHIFT + S", hl.dsp.window.move({ workspace = "special:magic" }))
hl.bind(mod .. " + Grave", hl.dsp.workspace.toggle_special("term"))
hl.bind(mod .. " + N", hl.dsp.workspace.toggle_special("notes"))
hl.bind(mod .. " + SHIFT + N", hl.dsp.window.move({ workspace = "special:notes", follow = false }))

-- Float / pin / toggle dynamic shadow rule live
hl.bind(mod .. " + SHIFT + Space", hl.dsp.window.float({ action = "toggle" }))
hl.bind(mod .. " + P", hl.dsp.window.pin({ action = "toggle" }))
hl.bind(mod .. " + CTRL + S", function()
    tile_no_shadow:set_enabled(not tile_no_shadow:is_enabled())
end)

hl.bind(mod .. " + mouse:0", hl.dsp.window.drag(), { mouse = true })
hl.bind(mod .. " + mouse:1", hl.dsp.window.resize(), { mouse = true })
