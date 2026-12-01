-- Animations, Curves, Gradient Borders, Inner Glow, Dim/Blur, Opacity & Shadows
-- Demonstrates:
--   * Custom cubic bezier curves and physics spring curves
--   * Full active animation tree inheritance:
--       global -> windows -> windowsMove
--              -> border
--              -> borderangle (rotating border gradients, `once` or `loop`)
--              -> fade -> fadeSwitch
--              -> workspaces -> workspacesIn / workspacesOut
--                            -> specialWorkspace -> specialWorkspaceIn / specialWorkspaceOut
--   * Multi-color border gradients (up to 10 stops + angle, OkLab blended)
--   * Inner glow (`decoration.glow.*`)
--   * Special workspace dimming + backdrop blur (`dim_special`, `blur.special`, `blur.size`)
--   * Per-window `dim_around`, `border_color`, and `border_size = 0` dynamic rules
--   * Workspace switch styles (`slide`, `slidevert`, `fade`, `slidefade N%`, `slidefadevert N%`, directions)
--   * Color formats (`#rrggbb`, `#rrggbbaa`, `0xAARRGGBB`, `rgb(...)`, `rgba(...)`)
--   * Active/inactive opacity with `fadeSwitch`, shadows, and runtime toggles

local mod = "SUPER"

hl.config({
    general = {
        gaps_in = 5,
        gaps_out = { top = 12, right = 18, bottom = 18, left = 18 },
        -- Extra horizontal/vertical gap between workspaces during `slide` / `slidevert`
        -- (not added to `slidefade` styles)
        gaps_workspaces = 32,
        -- Border width in points (0 disables borders; changing requires a restart)
        border_size = 2,
        col = {
            -- Multi-color gradients (up to 10 stops) with angle in degrees (Core Animation path;
            -- CPU fallback uses the first color). Blended in OkLab.
            active_border = { colors = { "#89b4fa", "#cba6f7", "#94e2d5" }, angle = 45 },
            inactive_border = "#45475acc",
        },
    },
    decoration = {
        -- System alpha applied via Dock bridge; transitions between active/inactive use `fadeSwitch`
        active_opacity = 1.0,
        inactive_opacity = 0.92,
        -- Dim & backdrop blur behind open special workspaces
        dim_special = 0.28,
        -- Dim behind windows matched by a `dim_around = true` window rule (never blurred)
        dim_around = 0.45,
        blur = {
            special = true,
            enabled = true,
            size = 10,
        },
        -- Inner glow along window edges (Core Animation path; single color per side)
        glow = {
            enabled = true,
            range = 12,
            render_power = 3,
            color = "rgba(137, 180, 250, 0.55)",
            color_inactive = "rgba(69, 71, 90, 0.25)",
        },
        -- Set false to disable macOS shadows on all managed windows
        shadow = {
            enabled = true,
        },
    },
    animations = {
        enabled = true,
        -- Reverses slide direction when switching between lowest and highest existing workspace
        workspace_wraparound = true,
    },
})

--------------------------------------------------------------------------------
-- 1. Curves (`hl.curve`)
--------------------------------------------------------------------------------
-- Built-in curves always available:
--   bezier "default" = {{0, 0.75}, {0.15, 1}}
--   bezier "linear"  = {{0, 0}, {1, 1}}
--   spring "default" = { stiffness = 250, damping = 25, mass = 1 }

-- Bezier control points must lie in [-1, 2]
hl.curve("easeOutQuint", { type = "bezier", points = { { 0.23, 1 }, { 0.32, 1 } } })
hl.curve("easeOutExpo", { type = "bezier", points = { { 0.16, 1 }, { 0.3, 1 } } })
hl.curve("overshoot", { type = "bezier", points = { { 0.05, 0.9 }, { 0.1, 1.05 } } })

-- Spring parameters (stiffness, damping, mass) must be finite and > 0.5
hl.curve("smoothSpring", { type = "spring", stiffness = 320, damping = 30, mass = 1 })
hl.curve("bouncySpring", { type = "spring", stiffness = 380, damping = 22, mass = 1 })

--------------------------------------------------------------------------------
-- 2. Animation Tree (`hl.animation`)
--------------------------------------------------------------------------------
-- `speed` is in units of 100ms in (0, 100]: e.g. speed = 3.5 -> 350ms.
-- For spring curves, `speed` is ignored at runtime (runs until settled) but must still be > 0.

-- Fallback for all active leaves
hl.animation({ leaf = "global", enabled = true, speed = 5, bezier = "easeOutQuint" })

-- Window tiling moves & resizes
hl.animation({ leaf = "windowsMove", enabled = true, speed = 4, spring = "smoothSpring" })

-- Active/inactive border color/gradient cross-fade (blended in OkLab)
hl.animation({ leaf = "border", enabled = true, speed = 2.5, bezier = "easeOutExpo" })

-- Slowly rotate the active border gradient continuously (`speed = 40` -> 4s per 360° turn)
hl.animation({ leaf = "borderangle", enabled = true, speed = 40, bezier = "linear", style = "loop" })

-- Active/inactive opacity fade
hl.animation({ leaf = "fadeSwitch", enabled = true, speed = 2, bezier = "linear" })

-- Numbered workspace transitions (incoming & outgoing can differ)
hl.animation({ leaf = "workspacesIn", enabled = true, speed = 4, bezier = "easeOutQuint", style = "slidefade 20%" })
hl.animation({ leaf = "workspacesOut", enabled = true, speed = 3.5, bezier = "easeOutExpo", style = "slidefade 20%" })

-- Special workspace open/close transitions
hl.animation({ leaf = "specialWorkspaceIn", enabled = true, speed = 3.5, bezier = "overshoot", style = "slide top 15%" })
hl.animation({ leaf = "specialWorkspaceOut", enabled = true, speed = 2.5, bezier = "easeOutExpo", style = "slidefadevert 15%" })

-- Per-workspace style override (applies to both incoming and outgoing when entering workspace 10)
hl.workspace_rule({
    workspace = "10",
    animation = "fade",
})

-- Highlight pinned windows with a warm gradient border; dim behind auth/password popups
hl.window_rule({
    name = "pinned-border",
    match = { pin = true },
    border_color = { colors = { "#f9e2af", "#fab387" }, angle = 45 },
})
hl.window_rule({
    name = "dim-around-auth",
    match = { class = [[^com\.(1password\.1password|bitwarden\.desktop)$]] },
    float = true,
    center = true,
    dim_around = true,
})

-- Hide the border entirely on Picture-in-Picture windows (`border_size = 0`)
hl.window_rule({
    name = "pip-borderless",
    match = { title = [[(?i)^picture[- ]in[- ]picture$]] },
    border_size = 0,
})

--------------------------------------------------------------------------------
-- 3. Runtime Appearance & Animation Toggles
--------------------------------------------------------------------------------

-- Toggle animations on/off live without reloading (works unless MeguriWM was
-- launched with `--no-animations`, which disables animations until restart).
hl.bind(mod .. " + A", function()
    local enabled = hl.get_config("animations.enabled")
    hl.config({ animations = { enabled = not enabled } })
    print("animations.enabled =", not enabled)
end, { description = "Toggle animations live" })

-- Switch between smooth spring and crisp bezier window motion live
local using_spring = true
hl.bind(mod .. " + SHIFT + A", function()
    using_spring = not using_spring
    if using_spring then
        hl.animation({ leaf = "windowsMove", enabled = true, speed = 4, spring = "smoothSpring" })
    else
        hl.animation({ leaf = "windowsMove", enabled = true, speed = 2.5, bezier = "easeOutExpo" })
    end
    print("windowsMove curve:", using_spring and "smoothSpring" or "easeOutExpo")
end, { description = "Toggle spring vs bezier window motion" })

-- Cycle inactive opacity preset (1.0 -> 0.92 -> 0.80 -> 1.0)
local opacities = { 1.0, 0.92, 0.80 }
local opacity_idx = 2
hl.bind(mod .. " + O", function()
    opacity_idx = (opacity_idx % #opacities) + 1
    hl.config({ decoration = { inactive_opacity = opacities[opacity_idx] } })
    print("inactive_opacity =", opacities[opacity_idx])
end, { description = "Cycle inactive window opacity" })

-- Toggle global window shadows live
hl.bind(mod .. " + SHIFT + O", function()
    local shadows = hl.get_config("decoration.shadow.enabled")
    hl.config({ decoration = { shadow = { enabled = not shadows } } })
end, { description = "Toggle window shadows" })

-- Basic navigation so this file is standalone-usable
for _, d in ipairs({ { "h", "left" }, { "j", "down" }, { "k", "up" }, { "l", "right" } }) do
    hl.bind(mod .. " + " .. d[1], hl.dsp.focus({ direction = d[2] }))
    hl.bind(mod .. " + SHIFT + " .. d[1], hl.dsp.window.swap({ direction = d[2] }))
end
for i = 1, 10 do
    local key = i % 10
    hl.bind(mod .. " + " .. key, hl.dsp.focus({ workspace = i }))
    hl.bind(mod .. " + SHIFT + " .. key, hl.dsp.window.move({ workspace = i }))
end
hl.bind(mod .. " + S", hl.dsp.workspace.toggle_special("magic"))
-- mouse:0 (left) and mouse:1 (right) each accept drag() or resize()
hl.bind(mod .. " + mouse:0", hl.dsp.window.drag(), { mouse = true })
hl.bind(mod .. " + mouse:1", hl.dsp.window.resize(), { mouse = true })
