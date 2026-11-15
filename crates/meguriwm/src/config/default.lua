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
})

hl.animation({ leaf = "global", enabled = true, speed = 8, bezier = "default" })

local mod = "SUPER" -- Option unless meguriwm.super is "command"

for _, d in ipairs({ { "h", "left" }, { "j", "down" }, { "k", "up" }, { "l", "right" } }) do
    hl.bind(mod .. " + " .. d[1], hl.dsp.focus({ direction = d[2] }))
    hl.bind(mod .. " + SHIFT + " .. d[1], hl.dsp.window.swap({ direction = d[2] }))
end

hl.bind(mod .. " + SHIFT + Space", hl.dsp.window.float({ action = "toggle" }))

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

hl.bind(mod .. " + mouse:0", hl.dsp.window.drag(), { mouse = true })   -- the left button
hl.bind(mod .. " + mouse:1", hl.dsp.window.resize(), { mouse = true }) -- the right button
