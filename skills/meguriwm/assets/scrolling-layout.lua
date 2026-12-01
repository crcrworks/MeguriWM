-- Niri-Style Scrolling Layout Configuration (~/.config/meguriwm/meguriwm.lua)
-- Demonstrates:
--   * `general.layout = "scrolling"` with per-workspace `"dwindle"` override
--   * Hyprland `scrolling.*` and `gestures.scrolling.*` options
--   * MeguriWM `meguriwm.scrolling.*` extensions (camera focus_fit, trackpad/wheel, struts)
--   * `hl.window_rule({ scrolling_width = ... })` for per-app initial column widths
--   * Scrolling `hl.dsp.layout(...)` commands (focus, move, colresize, rowresize, fit,
--     consume_or_expel, swapcol, movecol, movecoltoworkspace, center, inhibit_scroll)
--   * `hl.get_scrolling_offset()` and `hl.set_scrolling_offset(n)` camera scripting
--
-- Verify with: meguriwm config check --config scrolling-layout.lua

local mod = "SUPER"

hl.config({
    meguriwm = {
        super = "option",
        scrolling = {
            -- Camera follow rule: "on_overflow" (Niri default), "fit", "center", or "clamped_center"
            -- Takes precedence over `scrolling.focus_fit_method` when set.
            focus_fit = "on_overflow",
            -- Center a lone column when `scrolling.fullscreen_on_one_column = false`
            center_single_column = true,
            -- Closing a newly opened right-hand column restores the previous column and camera
            restore_prev_on_close = true,
            -- Never shrink a column narrower than its apps' minimum width
            respect_min_width = true,
            -- SUPER + 2-finger horizontal trackpad swipe scrolls the tape 1:1
            trackpad_scroll = true,
            trackpad_scroll_speed = 1.0,
            trackpad_invert = false,
            -- SUPER + mouse wheel notch steps left/right by column
            wheel_scroll = true,
            -- Extra left/right inset (pt) so adjacent columns peek into view
            struts_left = 24,
            struts_right = 24,
        },
    },
    general = {
        layout = "scrolling",
        gaps_in = 5, -- column gap = left + right (10pt), row gap = top + bottom (10pt)
        gaps_out = 14,
        border_size = 2,
        col = {
            active_border = { colors = { "#89b4fa", "#cba6f7" }, angle = 45 },
            inactive_border = "#45475a",
        },
    },
    scrolling = {
        column_width = 0.5,
        explicit_column_widths = "0.333, 0.5, 0.667, 1.0",
        follow_focus = 1, -- 0 = off, 1 = only if >= follow_min_visible, 2 = always
        follow_min_visible = 0.4,
        fullscreen_on_one_column = false,
        wrap_focus = false,
        wrap_swapcol = false,
    },
    gestures = {
        scrolling = {
            move_snap_to_grid = true,
            move_snap_cursor = true,
        },
    },
    animations = {
        enabled = true,
    },
    input = {
        follow_mouse = 1,
        mouse_refocus = false,
    },
})

--------------------------------------------------------------------------------
-- 1. Mixed Layouts (Per-Workspace) & Per-App Column Widths
--------------------------------------------------------------------------------

-- Workspace 10 stays dwindle (static filter required for `layout`)
hl.workspace_rule({
    workspace = "10",
    layout = "dwindle",
})

-- Wide initial column for browsers & IDEs; compact column for chat/notes
hl.window_rule({
    name = "wide-browsers",
    match = { class = [[^com\.(apple\.Safari|google\.Chrome|brave\.Browser)$]] },
    scrolling_width = 0.667,
})
hl.window_rule({
    name = "narrow-chat",
    match = { class = [[^com\.(tinyspeck\.slackmacgap|hnc\.Discord)$]] },
    scrolling_width = 0.333,
})

--------------------------------------------------------------------------------
-- 2. Column Navigation, Reordering & Stacking
--------------------------------------------------------------------------------

-- Focus columns (l/r) and windows within a column (u/d)
for _, d in ipairs({ { "h", "left" }, { "j", "down" }, { "k", "up" }, { "l", "right" } }) do
    hl.bind(mod .. " + " .. d[1], hl.dsp.focus({ direction = d[2] }))
    -- Niri-style move: moves single-window column or expels from multi-window column
    hl.bind(mod .. " + SHIFT + " .. d[1], hl.dsp.window.move({ direction = d[2] }))
end

-- Jump to first / last column
hl.bind(mod .. " + Home", hl.dsp.layout("focus first"))
hl.bind(mod .. " + End", hl.dsp.layout("focus last"))

-- Swap columns or move active column to the ends
hl.bind(mod .. " + CTRL + h", hl.dsp.layout("swapcol l"))
hl.bind(mod .. " + CTRL + l", hl.dsp.layout("swapcol r"))
hl.bind(mod .. " + SHIFT + Home", hl.dsp.layout("movecol first"))
hl.bind(mod .. " + SHIFT + End", hl.dsp.layout("movecol last"))

-- Consume neighbor window into this column or expel active window out
hl.bind(mod .. " + LeftBracket", hl.dsp.layout("consume_or_expel l"))
hl.bind(mod .. " + RightBracket", hl.dsp.layout("consume_or_expel r"))
hl.bind(mod .. " + CTRL + P", hl.dsp.layout("promote"))

--------------------------------------------------------------------------------
-- 3. Column & Row Sizing + Camera Control
--------------------------------------------------------------------------------

-- Cycle width presets from `scrolling.explicit_column_widths`
hl.bind(mod .. " + R", hl.dsp.layout("colresize +conf"))
hl.bind(mod .. " + SHIFT + R", hl.dsp.layout("colresize -conf"))

-- Fine column width & stacked row height adjustments
hl.bind(mod .. " + Equal", hl.dsp.layout("colresize +0.1"), { repeating = true })
hl.bind(mod .. " + Minus", hl.dsp.layout("colresize -0.1"), { repeating = true })
hl.bind(mod .. " + SHIFT + Equal", hl.dsp.layout("rowresize +0.1"), { repeating = true })
hl.bind(mod .. " + SHIFT + Minus", hl.dsp.layout("rowresize -0.1"), { repeating = true })
hl.bind(mod .. " + CTRL + 0", hl.dsp.layout("resetheight"))

-- Maximize column, expand into free space, or fit all visible columns
hl.bind(mod .. " + F", hl.dsp.layout("togglemax"))
hl.bind(mod .. " + SHIFT + F", hl.dsp.layout("fit expand"))
hl.bind(mod .. " + CTRL + F", hl.dsp.layout("fit visible"))

-- Camera positioning & scroll inhibition
hl.bind(mod .. " + C", hl.dsp.layout("center"))
hl.bind(mod .. " + SHIFT + C", hl.dsp.layout("centervisible"))
hl.bind(mod .. " + CTRL + C", hl.dsp.layout("fit_into_view"))
hl.bind(mod .. " + CTRL + I", hl.dsp.layout("inhibit_scroll toggle"))

-- Pan the camera manually by half a viewport width (MeguriWM `±Nw` extension)
hl.bind(mod .. " + PageUp", hl.dsp.layout("move +0.5w"))
hl.bind(mod .. " + PageDown", hl.dsp.layout("move -0.5w"))

-- Scripted camera nudge via `hl.get_scrolling_offset()` / `hl.set_scrolling_offset(n)`
hl.bind(mod .. " + CTRL + LeftArrow", function()
    local x = hl.get_scrolling_offset()
    if x then
        hl.set_scrolling_offset(x - 160)
    end
end, { repeating = true, description = "Pan scrolling camera left 160pt" })

hl.bind(mod .. " + CTRL + RightArrow", function()
    local x = hl.get_scrolling_offset()
    if x then
        hl.set_scrolling_offset(x + 160)
    end
end, { repeating = true, description = "Pan scrolling camera right 160pt" })

--------------------------------------------------------------------------------
-- 4. Workspaces, Moving Columns Across Workspaces & Mouse
--------------------------------------------------------------------------------

for i = 1, 10 do
    local key = i % 10
    hl.bind(mod .. " + " .. key, hl.dsp.focus({ workspace = i }))
    hl.bind(mod .. " + SHIFT + " .. key, hl.dsp.window.move({ workspace = i }))
    -- Move the entire column (preserving width & row weights) to workspace i
    hl.bind(mod .. " + CTRL + SHIFT + " .. key, hl.dsp.layout("movecoltoworkspace " .. i))
end

hl.bind(mod .. " + SHIFT + Space", hl.dsp.window.float({ action = "toggle" }))
hl.bind(mod .. " + S", hl.dsp.workspace.toggle_special("magic"))
hl.bind(mod .. " + SHIFT + S", hl.dsp.window.move({ workspace = "special:magic" }))

hl.bind(mod .. " + mouse:0", hl.dsp.window.drag(), { mouse = true })
hl.bind(mod .. " + mouse:1", hl.dsp.window.resize(), { mouse = true })
