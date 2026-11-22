-- Comprehensive single-file MeguriWM configuration showcasing all active features:
--   * All 29 effective hl.config options
--   * Bezier & spring curves and the full active animation tree
--   * Workspace rules (smart gaps, monitor bindings, switch styles, shadows)
--   * Window rules (static float/tile/workspace/pin/size/move/center + dynamic no_shadow)
--   * All active dispatchers, keybind options, mouse bindings, and submaps
--   * Queries, live runtime reconfiguration, events, a repeating hl.timer, env, and exec_cmd
--
-- Verify with: meguriwm config check --config full.lua

--------------------------------------------------------------------------------
-- 1. Environment & Core Configuration
--------------------------------------------------------------------------------

hl.env("EDITOR", "nvim")

hl.config({
    meguriwm = {
        super = "option", -- "option" (default) or "command"
    },
    general = {
        gaps_in = 5,
        gaps_out = { top = 12, right = 16, bottom = 16, left = 16 },
        gaps_workspaces = 24,
        border_size = 2, -- restart required if changed later
        col = {
            active_border = "rgba(89b4faff)",
            inactive_border = "rgba(45475acc)",
        },
        layout = "dwindle",
        no_focus_fallback = false,
    },
    decoration = {
        active_opacity = 1.0,
        inactive_opacity = 0.94,
        shadow = {
            enabled = true,
        },
    },
    animations = {
        enabled = true,
        workspace_wraparound = true,
    },
    input = {
        follow_mouse = 1, -- 0/"disabled", 1/"follow", 2/"detached"
        follow_mouse_threshold = 4,
        mouse_refocus = false,
        follow_mouse_shrink = 6,
        float_switch_override_focus = 1,
        special_fallthrough = false,
    },
    binds = {
        hide_special_on_workspace_change = false,
        window_direction_monitor_fallback = true,
        workspace_center_on = 1, -- 1 = window center, 0 = monitor center
    },
    cursor = {
        no_warps = false,
        warp_on_change_workspace = 0, -- 0/"disable", 1/"enable", 2/"force"
        warp_on_monitor_change = -1, -- -1 = follow warp_on_change_workspace
    },
    misc = {
        close_special_on_empty = true,
        mouse_move_focuses_monitor = true,
        disable_autoreload = false,
    },
})

--------------------------------------------------------------------------------
-- 2. Curves & Animations
--------------------------------------------------------------------------------

hl.curve("easeOutQuint", { type = "bezier", points = { { 0.23, 1 }, { 0.32, 1 } } })
hl.curve("snappySpring", { type = "spring", stiffness = 360, damping = 30, mass = 1 })

hl.animation({ leaf = "global", enabled = true, speed = 5, bezier = "easeOutQuint" })
-- Spring ignores speed at runtime (runs until settled), but speed > 0 is required for validation.
hl.animation({ leaf = "windowsMove", enabled = true, speed = 4, spring = "snappySpring" })
hl.animation({ leaf = "border", enabled = true, speed = 2.5, bezier = "easeOutQuint" })
hl.animation({ leaf = "fadeSwitch", enabled = true, speed = 2, bezier = "linear" })
hl.animation({ leaf = "workspacesIn", enabled = true, speed = 4, bezier = "easeOutQuint", style = "slidefade 15%" })
hl.animation({ leaf = "workspacesOut", enabled = true, speed = 4, bezier = "easeOutQuint", style = "slidefade 15%" })
hl.animation({ leaf = "specialWorkspaceIn", enabled = true, speed = 3.5, bezier = "easeOutQuint", style = "slidefadevert 10%" })
hl.animation({ leaf = "specialWorkspaceOut", enabled = true, speed = 3, bezier = "easeOutQuint", style = "slidefadevert 10%" })

--------------------------------------------------------------------------------
-- 3. Workspace Rules
--------------------------------------------------------------------------------

-- Smart gaps: generous horizontal margins when only 1 or 2 tiled windows are visible
local single_tile_rule = hl.workspace_rule({
    workspace = "w[tv1] s[false]",
    gaps_out = { top = 16, right = 180, bottom = 16, left = 180 },
})
hl.workspace_rule({
    workspace = "w[tv2] s[false]",
    gaps_out = { top = 16, right = 60, bottom = 16, left = 60 },
})

-- Compact workspace 10 (e.g. dashboards / monitoring) with fade transition & no shadows
hl.workspace_rule({
    workspace = "10",
    gaps_in = 2,
    gaps_out = 4,
    animation = "fade",
    no_shadow = true,
})

-- Special workspaces use slightly larger outer margins and vertical slide
hl.workspace_rule({
    workspace = "s[true]",
    gaps_out = 48,
    animation = "slidevert",
})

--------------------------------------------------------------------------------
-- 4. Window Rules
--------------------------------------------------------------------------------

-- Float macOS utility apps and center them in the visible frame
hl.window_rule({
    name = "float-utilities",
    match = {
        class = [[^com\.apple\.(systempreferences|calculator|ActivityMonitor|Preview)$]],
    },
    float = true,
    center = true,
})

-- Float Finder copy/info dialogs (non-main Finder windows) while keeping regular Finder tiled
hl.window_rule({
    name = "finder-dialogs",
    match = {
        class = [[^com\.apple\.finder$]],
        title = [[.*(Info|Copy|Move|Trash).*]],
    },
    float = true,
    center = true,
})

-- Picture-in-Picture: float, pin across workspaces, place in bottom-right corner
hl.window_rule({
    name = "pip",
    match = {
        title = [[(?i)^picture[- ]in[- ]picture$]],
    },
    float = true,
    pin = true,
    size = { "min(monitor_w * 0.28, 520)", "min(monitor_h * 0.28, 300)" },
    move = { "monitor_w - window_w - 24", "monitor_h - window_h - 24" },
})

-- Route apps to dedicated workspaces
hl.window_rule({
    name = "browser-ws2",
    match = { class = [[^com\.apple\.Safari$]] },
    workspace = "2",
})
hl.window_rule({
    name = "music-ws9-silent",
    match = { class = [[^com\.apple\.Music$]] },
    workspace = "9 silent",
})

-- Named scratchpad terminal
hl.window_rule({
    name = "scratchpad-term",
    match = { class = [[^com\.mitchellh\.ghostty$]], title = [[^scratchpad$]] },
    workspace = "special:term",
    float = true,
    size = { "monitor_w * 0.65", "monitor_h * 0.65" },
    center = true,
})

-- Dynamic effect: drop shadows on unfocused tiled windows. Focused and floating windows
-- don't match, so workspace rules (workspace 10's no_shadow) and the global setting decide.
hl.window_rule({
    name = "shadow-unfocused-tiles",
    match = { float = false, focus = false },
    no_shadow = true,
})

--------------------------------------------------------------------------------
-- 5. Keybindings & Mouse Bindings
--------------------------------------------------------------------------------

local mod = "SUPER"

-- Directional focus (h/j/k/l + macOS arrow keys), swap, and cross-monitor move
local directions = {
    { "h", "LeftArrow", "left" },
    { "j", "DownArrow", "down" },
    { "k", "UpArrow", "up" },
    { "l", "RightArrow", "right" },
}
for _, d in ipairs(directions) do
    local vim_key, arrow_key, dir = d[1], d[2], d[3]
    hl.bind(mod .. " + " .. vim_key, hl.dsp.focus({ direction = dir }))
    hl.bind(mod .. " + " .. arrow_key, hl.dsp.focus({ direction = dir }))
    hl.bind(mod .. " + SHIFT + " .. vim_key, hl.dsp.window.swap({ direction = dir }))
    hl.bind(mod .. " + CTRL + " .. vim_key, hl.dsp.window.move({ direction = dir }))
end

-- Float, pin, relative resize
hl.bind(mod .. " + SHIFT + Space", hl.dsp.window.float({ action = "toggle" }), { description = "Toggle floating" })
hl.bind(mod .. " + P", hl.dsp.window.pin({ action = "toggle" }), { description = "Toggle pin on floating window" })
hl.bind(mod .. " + Equal", hl.dsp.window.resize({ x = 120, y = 120, relative = true }), { repeating = true })
hl.bind(mod .. " + Minus", hl.dsp.window.resize({ x = -120, y = -120, relative = true }), { repeating = true })

-- Workspaces 1..10: focus, pull to current monitor, move, silent move
for i = 1, 10 do
    local key = i % 10
    hl.bind(mod .. " + " .. key, hl.dsp.focus({ workspace = i }))
    hl.bind(mod .. " + CTRL + " .. key, hl.dsp.focus({ workspace = i, on_current_monitor = true }))
    hl.bind(mod .. " + SHIFT + " .. key, hl.dsp.window.move({ workspace = i }))
    hl.bind(mod .. " + CTRL + SHIFT + " .. key, hl.dsp.window.move({ workspace = i, follow = false }))
end

-- Relative workspace cycling on current monitor
hl.bind(mod .. " + RightBracket", hl.dsp.focus({ workspace = "r+1" }))
hl.bind(mod .. " + LeftBracket", hl.dsp.focus({ workspace = "r-1" }))

-- Toggle between current and previous workspace via query + dispatch
hl.bind(mod .. " + Tab", function()
    local prev = hl.get_last_workspace()
    if prev then
        hl.dispatch(hl.dsp.focus({ workspace = prev }))
    end
end, { description = "Jump to previous workspace" })

-- Monitor focus & workspace swapping
hl.bind(mod .. " + Comma", hl.dsp.focus({ monitor = "-1" }))
hl.bind(mod .. " + Period", hl.dsp.focus({ monitor = "+1" }))
hl.bind(mod .. " + SHIFT + Comma", hl.dsp.window.move({ monitor = "-1" }))
hl.bind(mod .. " + SHIFT + Period", hl.dsp.window.move({ monitor = "+1" }))
hl.bind(mod .. " + CTRL + Period", hl.dsp.workspace.move({ monitor = "+1" }))
hl.bind(mod .. " + SHIFT + Slash", hl.dsp.workspace.swap_monitors({ monitor1 = "current", monitor2 = "+1" }))

-- Scratchpads (special workspaces)
hl.bind(mod .. " + S", hl.dsp.workspace.toggle_special("magic"))
hl.bind(mod .. " + SHIFT + S", hl.dsp.window.move({ workspace = "special:magic" }))
hl.bind(mod .. " + Grave", hl.dsp.workspace.toggle_special("term"))

-- Toggle smart single-tile gaps live at runtime
hl.bind(mod .. " + Z", function()
    local enabled = single_tile_rule:is_enabled()
    single_tile_rule:set_enabled(not enabled)
    print("single-tile centered gaps:", not enabled)
end, { description = "Toggle single-tile centered gaps" })

-- Launchers, reload, exit
hl.bind(mod .. " + Return", hl.dsp.exec_cmd("open -a Ghostty"))
hl.bind(mod .. " + SHIFT + R", hl.dsp.reload_config())
hl.bind(mod .. " + CTRL + SHIFT + Q", hl.dsp.exit())

-- Mouse bindings: only mouse:0 (left) and mouse:1 (right), each bound to drag() or resize()
hl.bind(mod .. " + mouse:0", hl.dsp.window.drag(), { mouse = true })
hl.bind(mod .. " + mouse:1", hl.dsp.window.resize(), { mouse = true })

--------------------------------------------------------------------------------
-- 6. Submap: Modal Resize Mode
--------------------------------------------------------------------------------

hl.bind(mod .. " + R", hl.dsp.submap("resize"), { description = "Enter resize submap" })

hl.define_submap("resize", function()
    local step = 50
    hl.bind("h", hl.dsp.window.resize({ x = -step, y = 0, relative = true }), { repeating = true })
    hl.bind("l", hl.dsp.window.resize({ x = step, y = 0, relative = true }), { repeating = true })
    hl.bind("k", hl.dsp.window.resize({ x = 0, y = -step, relative = true }), { repeating = true })
    hl.bind("j", hl.dsp.window.resize({ x = 0, y = step, relative = true }), { repeating = true })
    hl.bind("Escape", hl.dsp.submap("reset"))
    hl.bind("Return", hl.dsp.submap("reset"))
    hl.bind("catchall", hl.dsp.no_op())
end)

--------------------------------------------------------------------------------
-- 7. Events & Timers (Startup Summary, Submap Feedback, Periodic Report)
--------------------------------------------------------------------------------

-- Queries work from `hyprland.start` onward, not at the top level during startup.
hl.on("hyprland.start", function()
    local mons = hl.get_monitors()
    local wins = hl.get_windows()
    print(string.format("MeguriWM ready: %d monitor(s), %d managed window(s)", #mons, #wins))
end)

-- Repeating timer, created disabled and toggled with SUPER + CTRL + T.
local report = hl.timer(function()
    local ws = hl.get_active_workspace()
    if ws then
        print(string.format("workspace %s: %d window(s)", ws.name, ws.windows))
    end
end, { timeout = 30000, type = "repeat" })
report:set_enabled(false)

hl.bind(mod .. " + CTRL + T", function()
    report:set_enabled(not report:is_enabled())
    print("periodic report:", report:is_enabled())
end, { description = "Toggle periodic workspace report" })

hl.on("keybinds.submap", function(name)
    -- Visual indicator: tint active border amber while in resize submap
    if name == "resize" then
        hl.config({ general = { col = { active_border = "#f9e2af" } } })
    else
        hl.config({ general = { col = { active_border = "rgba(89b4faff)" } } })
    end
end)
