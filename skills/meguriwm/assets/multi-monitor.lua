-- Multi-monitor MeguriWM configuration
-- Demonstrates:
--   * Binding workspaces 1..10 to specific displays (`desc:` prefix, 0-based index, exact name, UUID)
--   * Setting each monitor's default workspace (`default = true`)
--   * Monitor-aware gap rules (`m[desc:...]`)
--   * Per-monitor workspace cycling (`r+N`, `r-N`, `r~N`)
--   * Pulling a workspace onto the focused monitor (`on_current_monitor = true`)
--   * Moving windows & workspaces across displays, and swapping monitor workspaces
--   * Cursor warping and directional monitor fallback
--   * Logging display attach/detach/focus events
--
-- Tip: `meguriwm debug windows --redact` lists each display's name and UUID under
-- `displays:` (--redact hides only window titles and app names).

local mod = "SUPER"

hl.config({
    general = {
        gaps_in = 5,
        gaps_out = 16,
        border_size = 2,
        col = {
            active_border = "#89b4fa",
            inactive_border = "#45475a",
        },
        no_focus_fallback = false,
    },
    binds = {
        -- Directional focus/move crosses display edges to adjacent monitors
        window_direction_monitor_fallback = true,
        -- When focusing a workspace on another monitor: 1 = warp to window center, 0 = monitor center
        workspace_center_on = 1,
    },
    misc = {
        -- Moving pointer onto another display automatically focuses that display
        mouse_move_focuses_monitor = true,
    },
    cursor = {
        no_warps = false,
        -- 0 = disable, 1 = enable, 2 = force (even when no_warps = true)
        warp_on_change_workspace = 0,
        -- -1 = inherit warp_on_change_workspace; 1 = warp when switching across monitors
        warp_on_monitor_change = 1,
    },
})

--------------------------------------------------------------------------------
-- Workspace-to-Monitor Bindings
--------------------------------------------------------------------------------
-- Selector formats accepted by `monitor`:
--   "desc:DELL"               -- prefix match on NSScreen.localizedName
--   "Built-in Retina Display" -- exact match on localizedName
--   "0" / "1"                 -- 0-based display index (0 = main display)
--   "<UUID>"                  -- case-insensitive display UUID
-- Note: `monitor` only takes effect on single numbered workspaces ("1".."10")
-- or "special:<name>", NOT on ranges like "r[1-5]".

-- Bind workspaces 1..5 to an external ultrawide (default workspace 1)
for ws = 1, 5 do
    hl.workspace_rule({
        workspace = tostring(ws),
        monitor = "desc:DELL",
        default = (ws == 1),
    })
end

-- Bind workspaces 6..10 to the MacBook built-in screen (default workspace 6)
for ws = 6, 10 do
    hl.workspace_rule({
        workspace = tostring(ws),
        monitor = "desc:Built-in",
        default = (ws == 6),
    })
end

--------------------------------------------------------------------------------
-- Per-Monitor Gap Rules (`m[...]`)
--------------------------------------------------------------------------------

-- Ultrawide: center a single tile with generous left/right margins
hl.workspace_rule({
    workspace = "m[desc:DELL] w[tv1] s[false]",
    gaps_out = { top = 16, right = 420, bottom = 16, left = 420 },
})
hl.workspace_rule({
    workspace = "m[desc:DELL] w[tv2] s[false]",
    gaps_out = { top = 16, right = 140, bottom = 16, left = 140 },
})

-- Built-in laptop display: tighter gaps to maximize screen real estate
hl.workspace_rule({
    workspace = "m[desc:Built-in]",
    gaps_in = 3,
    gaps_out = 8,
})

--------------------------------------------------------------------------------
-- Navigation & Cross-Monitor Keybindings
--------------------------------------------------------------------------------

for _, d in ipairs({ { "h", "left" }, { "j", "down" }, { "k", "up" }, { "l", "right" } }) do
    -- Focus crosses to neighboring display at edge (window_direction_monitor_fallback = true)
    hl.bind(mod .. " + " .. d[1], hl.dsp.focus({ direction = d[2] }))
    -- Swap within current workspace
    hl.bind(mod .. " + SHIFT + " .. d[1], hl.dsp.window.swap({ direction = d[2] }))
    -- Move window in direction (crosses to neighboring monitor's workspace at edge)
    hl.bind(mod .. " + CTRL + " .. d[1], hl.dsp.window.move({ direction = d[2] }))
end

-- Focus monitor by cycle (+1/-1) or direction (l/r/u/d)
hl.bind(mod .. " + Period", hl.dsp.focus({ monitor = "+1" }))
hl.bind(mod .. " + Comma", hl.dsp.focus({ monitor = "-1" }))
hl.bind(mod .. " + CTRL + LeftArrow", hl.dsp.focus({ monitor = "l" }))
hl.bind(mod .. " + CTRL + RightArrow", hl.dsp.focus({ monitor = "r" }))
hl.bind(mod .. " + CTRL + UpArrow", hl.dsp.focus({ monitor = "u" }))
hl.bind(mod .. " + CTRL + DownArrow", hl.dsp.focus({ monitor = "d" }))

-- Move focused window to next/prev monitor (with or without following focus)
hl.bind(mod .. " + SHIFT + Period", hl.dsp.window.move({ monitor = "+1", follow = true }))
hl.bind(mod .. " + SHIFT + Comma", hl.dsp.window.move({ monitor = "-1", follow = true }))
hl.bind(mod .. " + CTRL + SHIFT + Period", hl.dsp.window.move({ monitor = "+1", follow = false }))

-- Move current workspace to another monitor, or swap active workspaces between displays
hl.bind(mod .. " + CTRL + M", hl.dsp.workspace.move({ monitor = "+1" }))
hl.bind(mod .. " + SHIFT + M", hl.dsp.workspace.swap_monitors({ monitor1 = "current", monitor2 = "+1" }))

-- Workspace switching:
--   SUPER + 1..0        -> focus workspace (switches monitor focus if on another display)
--   SUPER + CTRL + 1..0 -> pull workspace onto the currently focused monitor
--   SUPER + SHIFT + 1..0 -> move window to workspace and follow
for i = 1, 10 do
    local key = i % 10
    hl.bind(mod .. " + " .. key, hl.dsp.focus({ workspace = i }))
    hl.bind(mod .. " + CTRL + " .. key, hl.dsp.focus({ workspace = i, on_current_monitor = true }))
    hl.bind(mod .. " + SHIFT + " .. key, hl.dsp.window.move({ workspace = i }))
end

-- Per-monitor relative workspace navigation (`r+1`, `r-1`, `r~1`..`r~5`)
-- Counts only workspaces available to the focused monitor (skipping ones bound to/on other displays).
hl.bind(mod .. " + RightBracket", hl.dsp.focus({ workspace = "r+1" }))
hl.bind(mod .. " + LeftBracket", hl.dsp.focus({ workspace = "r-1" }))
for n = 1, 5 do
    hl.bind(mod .. " + F" .. n, hl.dsp.focus({ workspace = "r~" .. n }))
end

-- Jump to previous workspace on the SAME monitor
hl.bind(mod .. " + Tab", function()
    local m = hl.get_active_monitor()
    local prev = m and hl.get_last_workspace(m)
    if prev then
        hl.dispatch(hl.dsp.focus({ workspace = prev }))
    end
end)

-- Mouse drag-move & drag-resize: mouse:0 (left) and mouse:1 (right) each accept drag() or resize()
hl.bind(mod .. " + mouse:0", hl.dsp.window.drag(), { mouse = true })
hl.bind(mod .. " + mouse:1", hl.dsp.window.resize(), { mouse = true })

--------------------------------------------------------------------------------
-- Monitor Events
--------------------------------------------------------------------------------

hl.on("hyprland.start", function()
    for _, m in ipairs(hl.get_monitors()) do
        print(string.format(
            "monitor[%d] %s (%dx%d @ %.0fHz, scale %.1f, ws=%s)",
            m.id,
            m.name,
            m.mode.width,
            m.mode.height,
            m.refresh_rate,
            m.scale,
            m.active_workspace and m.active_workspace.name or "-"
        ))
    end
end)

hl.on("monitor.added", function(m)
    print("monitor added:", m.id, m.name)
end)

hl.on("monitor.removed", function(m)
    -- `m.name` is readable only inside this callback; hardware fields are 0/"".
    print("monitor removed:", m.name)
end)

hl.on("monitor.focused", function(m)
    print("monitor focused:", m.id, m.name)
end)
