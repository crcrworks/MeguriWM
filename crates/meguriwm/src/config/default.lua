-- MeguriWM's built-in config, used when there is no config file. It is written as
-- a Hyprland config is (docs/development/config.md); copy it to
-- ~/.config/meguriwm/meguriwm.lua to change it.

hl.config({
    general = {
        gaps_in     = 5,
        gaps_out    = 20,
        border_size = 1,
        col = {
            active_border   = "0xffffffff",
            inactive_border = "0xff444444",
        },
        layout = "dwindle",
    },
    animations = { enabled = true },
    input = {
        -- Moving the pointer focuses the window under it; 0 turns that off, but for
        -- going between a tile and a floating window (float_switch_override_focus).
        follow_mouse                = 1,
        follow_mouse_threshold      = 0, -- points the pointer must go first
        mouse_refocus               = true,
        follow_mouse_shrink         = 0, -- points in from the edges of unfocused windows
        float_switch_override_focus = 1, -- with follow_mouse 0: focus on going between tiles and floating windows
    },
})

hl.animation({ leaf = "global", enabled = true, speed = 8, bezier = "default" })

-- Workspace rules change the gaps of the workspaces they match, as the windows come
-- and go: here, 300 points on the left and right with one tile, 150 with two.
-- w[tv1] is one visible tile (docs/development/config.md, "ワークスペースルール").
-- hl.workspace_rule({ workspace = "w[tv1]", gaps_out = { top = 20, right = 300, bottom = 20, left = 300 } })
-- hl.workspace_rule({ workspace = "w[tv2]", gaps_out = { top = 20, right = 150, bottom = 20, left = 150 } })

-- How a resize is shown while the app resizes the window. By default the window is
-- clipped, at its own size, as the drag has it. `scale = true` shows it scaled
-- instead, as `--no-clip` does; `drag_outline = true` shows only the borders while a
-- resize drag goes on. `live = true` instead resizes the actual window through AX
-- on every pointer update without a transform, clip or outline proxy
-- (docs/development/config.md, "設定値").
-- hl.config({ meguriwm = { resize = { scale = false, drag_outline = false, live = false } } })

local mod = "SUPER" -- Option unless meguriwm.super is "command"

for _, d in ipairs({ { "h", "left" }, { "j", "down" }, { "k", "up" }, { "l", "right" } }) do
    hl.bind(mod .. " + " .. d[1], hl.dsp.focus({ direction = d[2] }))
    hl.bind(mod .. " + SHIFT + " .. d[1], hl.dsp.window.swap({ direction = d[2] }))
end

hl.bind(mod .. " + SHIFT + Space", hl.dsp.window.float({ action = "toggle" }))
-- A pinned window goes along to every workspace shown; only floating windows pin.
hl.bind(mod .. " + P", hl.dsp.window.pin({ action = "toggle" }))

-- As in Hyprland, positive values move the dividers next to the window right and
-- down: Equal grows a window on the left or at the top, Minus one on the right or at
-- the bottom. A floating window grows about its centre with Equal.
hl.bind(mod .. " + Equal", hl.dsp.window.resize({ x = 150, y = 150, relative = true }), { repeating = true })
hl.bind(mod .. " + Minus", hl.dsp.window.resize({ x = -150, y = -150, relative = true }), { repeating = true })

for i = 1, 10 do
    local key = i % 10 -- workspace 10 is on the 0 key
    hl.bind(mod .. " + " .. key, hl.dsp.focus({ workspace = i }))
    hl.bind(mod .. " + SHIFT + " .. key, hl.dsp.window.move({ workspace = i }))
end

-- A special workspace (a scratchpad) opens over the workspace shown, and closes
-- again; new windows go into it while it is open. As Hyprland's example config.
hl.bind(mod .. " + S", hl.dsp.workspace.toggle_special("magic"))
hl.bind(mod .. " + SHIFT + S", hl.dsp.window.move({ workspace = "special:magic" }))

hl.bind(mod .. " + mouse:0", hl.dsp.window.drag(), { mouse = true })   -- the left button
hl.bind(mod .. " + mouse:1", hl.dsp.window.resize(), { mouse = true }) -- the right button

-- Without Option: grabbing a tile's title bar moves it, and the edge of one resizes
-- it, as macOS windows are grabbed. A title bar the app draws itself (a browser's tab
-- strip) is left to the app, as is a press under the screenshot selection; set either
-- to false to only have the bindings above (meguriwm.mouse.drag_title_bar,
-- title_bar_height, resize_on_border, border_grab_area).
hl.config({
    meguriwm = {
        mouse = {
            drag_title_bar   = true,
            title_bar_height = 28,
            resize_on_border = true,
            border_grab_area = 6,
        },
    },
})
