-- Minimal MeguriWM configuration (~/.config/meguriwm/meguriwm.lua)
-- Clean daily-driver setup with zero notices under `meguriwm config check`.

local mod = "SUPER" -- Option by default (set meguriwm.super = "command" for Command)

hl.config({
    meguriwm = {
        super = "option",
    },
    general = {
        gaps_in = 5,
        gaps_out = 16,
        border_size = 2, -- a later change takes effect only after a restart
        col = {
            active_border = "#89b4fa",
            inactive_border = "#45475a",
        },
        layout = "dwindle",
    },
    decoration = {
        active_opacity = 1.0,
        inactive_opacity = 0.95,
        shadow = { enabled = true },
    },
    animations = {
        enabled = true,
    },
    input = {
        follow_mouse = 1,
        mouse_refocus = false,
    },
})

hl.curve("easeOutQuint", { type = "bezier", points = { { 0.23, 1 }, { 0.32, 1 } } })
hl.animation({ leaf = "global", enabled = true, speed = 4, bezier = "easeOutQuint" })
hl.animation({ leaf = "workspaces", enabled = true, speed = 3.5, bezier = "easeOutQuint", style = "slidefade 20%" })

-- Focus & swap with vim keys (h/j/k/l)
for _, dir in ipairs({ { "h", "left" }, { "j", "down" }, { "k", "up" }, { "l", "right" } }) do
    hl.bind(mod .. " + " .. dir[1], hl.dsp.focus({ direction = dir[2] }))
    hl.bind(mod .. " + SHIFT + " .. dir[1], hl.dsp.window.swap({ direction = dir[2] }))
end

-- Float, pin, resize
hl.bind(mod .. " + SHIFT + Space", hl.dsp.window.float({ action = "toggle" }))
hl.bind(mod .. " + P", hl.dsp.window.pin({ action = "toggle" }))
hl.bind(mod .. " + Equal", hl.dsp.window.resize({ x = 120, y = 120, relative = true }), { repeating = true })
hl.bind(mod .. " + Minus", hl.dsp.window.resize({ x = -120, y = -120, relative = true }), { repeating = true })

-- Workspaces 1..10 (10 is on the 0 key)
for i = 1, 10 do
    local key = i % 10
    hl.bind(mod .. " + " .. key, hl.dsp.focus({ workspace = i }))
    hl.bind(mod .. " + SHIFT + " .. key, hl.dsp.window.move({ workspace = i }))
    hl.bind(mod .. " + CTRL + SHIFT + " .. key, hl.dsp.window.move({ workspace = i, follow = false }))
end

-- Scratchpad (special:magic)
hl.bind(mod .. " + S", hl.dsp.workspace.toggle_special("magic"))
hl.bind(mod .. " + SHIFT + S", hl.dsp.window.move({ workspace = "special:magic" }))

-- Mouse drag (left button = mouse:0) and drag-resize (right button = mouse:1)
hl.bind(mod .. " + mouse:0", hl.dsp.window.drag(), { mouse = true })
hl.bind(mod .. " + mouse:1", hl.dsp.window.resize(), { mouse = true })

-- Reload & launcher
hl.bind(mod .. " + SHIFT + R", hl.dsp.reload_config())
hl.bind(mod .. " + Return", hl.dsp.exec_cmd("open -a Terminal"))
