-- Submaps, Lua Scripting, Queries, Dispatch, Notifications, Events, Timers & Live Reconfiguration
-- Demonstrates:
--   * Modal submap with `catchall` and `submap_universal` escape
--   * One-shot leader submap with automatic `"reset"` after any bound key
--   * Keybind handles (`:set_enabled`, `:is_enabled`, `:remove`, metadata fields)
--   * Querying windows, workspaces, monitors, and cursor (`hl.get_*`)
--   * Executing dispatchers from Lua (`hl.dispatch`), including `hl.dsp.layout(...)`
--   * HUD notifications (`hl.notification.create` / `hl.notification.get` + `:pause`/`:dismiss`)
--   * Subscribing to all 16 firing `hl.on` events with exact argument signatures
--   * Repeating & oneshot `hl.timer` handles (`:set_enabled`, `:set_timeout`)
--   * Live runtime updates via `hl.config` without full reload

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
    },
    input = {
        follow_mouse = 1,
    },
})

--------------------------------------------------------------------------------
-- 1. Modal & One-Shot Submaps
--------------------------------------------------------------------------------

-- Persistent modal submap: stays active until Escape / Return
hl.bind(mod .. " + R", hl.dsp.submap("resize"), { description = "Enter resize mode" })

hl.define_submap("resize", function()
    hl.bind("h", hl.dsp.window.resize({ x = -60, y = 0, relative = true }), { repeating = true })
    hl.bind("l", hl.dsp.window.resize({ x = 60, y = 0, relative = true }), { repeating = true })
    hl.bind("k", hl.dsp.window.resize({ x = 0, y = -60, relative = true }), { repeating = true })
    hl.bind("j", hl.dsp.window.resize({ x = 0, y = 60, relative = true }), { repeating = true })
    hl.bind("SHIFT + h", hl.dsp.window.resize({ x = -15, y = 0, relative = true }), { repeating = true })
    hl.bind("SHIFT + l", hl.dsp.window.resize({ x = 15, y = 0, relative = true }), { repeating = true })
    hl.bind("Escape", hl.dsp.submap("reset"))
    hl.bind("Return", hl.dsp.submap("reset"))
    -- Swallow all other keys while in resize mode so they don't type into the active app
    hl.bind("catchall", hl.dsp.no_op())
end)

-- One-shot submap: second argument `"reset"` automatically returns to default submap after 1 key
hl.bind(mod .. " + Space", hl.dsp.submap("leader"), { description = "Open leader menu" })

hl.define_submap("leader", "reset", function()
    hl.bind("t", hl.dsp.exec_cmd("open -a Ghostty"), { description = "Launch Ghostty" })
    hl.bind("b", hl.dsp.exec_cmd("open -a Safari"), { description = "Launch Safari" })
    hl.bind("f", hl.dsp.window.float({ action = "toggle" }), { description = "Toggle float" })
    hl.bind("p", hl.dsp.window.pin({ action = "toggle" }), { description = "Toggle pin" })
    hl.bind("s", hl.dsp.layout("togglesplit"), { description = "Toggle dwindle split" })
    hl.bind("r", hl.dsp.reload_config(), { description = "Reload config" })
    hl.bind("Escape", hl.dsp.submap("reset"))
end)

-- Universal panic reset: works from ANY submap
hl.bind(mod .. " + Escape", hl.dsp.submap("reset"), { submap_universal = true })

--------------------------------------------------------------------------------
-- 2. Queries (`hl.get_*`) & Dispatch (`hl.dispatch`)
--------------------------------------------------------------------------------

-- Inspect active window, active workspace, monitors, and cursor (output goes to stderr as `lua: ...`)
hl.bind(mod .. " + I", function()
    local w = hl.get_active_window()
    if w then
        print(string.format(
            "active window: %s (%s) title=%q ws=%s pos=(%d,%d) size=%dx%d float=%s pin=%s",
            w.address,
            w.class,
            w.title,
            w.workspace and w.workspace.name or "-",
            w.at.x,
            w.at.y,
            w.size.x,
            w.size.y,
            tostring(w.floating),
            tostring(w.pinned)
        ))
    else
        print("active window: nil")
    end

    local pos = hl.get_cursor_pos()
    local cm = hl.get_monitor_at_cursor()
    if pos and cm then
        print(string.format("cursor: (%.0f, %.0f) on %s (id=%d)", pos.x, pos.y, cm.name, cm.id))
    end

    local ws = hl.get_active_workspace()
    if ws then
        print(string.format("workspace %s has %d mapped window(s)", ws.name, ws.windows))
    end
end, { description = "Inspect active WM state" })

-- Jump to the first empty numbered workspace (1..10) on the current session
hl.bind(mod .. " + E", function()
    local used = {}
    for _, ws in ipairs(hl.get_workspaces()) do
        if ws.id and not ws.is_empty then
            used[ws.id] = true
        end
    end
    for i = 1, 10 do
        if not used[i] then
            local res = hl.dispatch(hl.dsp.focus({ workspace = i }))
            if not res.ok then
                print("focus failed:", res.code, res.error)
            end
            return
        end
    end
    print("all 10 workspaces have windows")
end, { description = "Switch to first empty workspace" })

-- Move focused window to the first empty workspace and verify via post-dispatch query
hl.bind(mod .. " + SHIFT + E", function()
    local used = {}
    for _, ws in ipairs(hl.get_workspaces()) do
        if ws.id and not ws.is_empty then
            used[ws.id] = true
        end
    end
    for i = 1, 10 do
        if not used[i] then
            hl.dispatch(hl.dsp.window.move({ workspace = i }))
            -- Snapshot cache was invalidated by hl.dispatch, so this reads the new state:
            local now = hl.get_active_workspace()
            print("moved window to workspace:", now and now.name or "?")
            return
        end
    end
end, { description = "Move window to first empty workspace" })

-- Toggle between current and previous workspace
hl.bind(mod .. " + Tab", function()
    local prev = hl.get_last_workspace()
    if prev then
        hl.dispatch(hl.dsp.focus({ workspace = prev }))
    end
end)

-- Zen mode: toggle gaps & inactive dimming live via `hl.config`
local zen = false
hl.bind(mod .. " + Z", function()
    zen = not zen
    if zen then
        hl.config({
            general = { gaps_in = 0, gaps_out = 0 },
            decoration = { inactive_opacity = 1.0 },
        })
    else
        hl.config({
            general = { gaps_in = 5, gaps_out = 16 },
            decoration = { inactive_opacity = 0.94 },
        })
    end
end, { description = "Toggle Zen mode (zero gaps)" })

-- Dynamic keybind handle control: enable/disable another keybind at runtime
local protected_exit = hl.bind(mod .. " + CTRL + SHIFT + Q", hl.dsp.exit(), {
    description = "Exit MeguriWM (locked by default)",
})
if protected_exit then
    protected_exit:set_enabled(false)
end

hl.bind(mod .. " + CTRL + SHIFT + L", function()
    if protected_exit then
        local next_state = not protected_exit:is_enabled()
        protected_exit:set_enabled(next_state)
        print("exit bind enabled:", next_state)
    end
end, { description = "Arm/disarm exit keybind" })

--------------------------------------------------------------------------------
-- 3. Timers (`hl.timer`)
--------------------------------------------------------------------------------

-- Each timer callback may run for up to 50ms of Lua.

-- Oneshot timer: fires once, 2s after the config loads
hl.timer(function()
    print("post-start check: managing", #hl.get_windows(), "mapped window(s)")
end, { timeout = 2000, type = "oneshot" })

-- Repeating timer, created disabled. SUPER + CTRL + H toggles it; SUPER + CTRL + SHIFT + H
-- switches its interval between 60s and 10s (`:set_timeout` restarts it from now).
local heartbeat = hl.timer(function()
    local ws = hl.get_active_workspace()
    if ws then
        print("heartbeat active ws:", ws.name, "windows:", ws.windows)
    end
end, { timeout = 60000, type = "repeat" })
heartbeat:set_enabled(false)

hl.bind(mod .. " + CTRL + H", function()
    heartbeat:set_enabled(not heartbeat:is_enabled())
    print("heartbeat enabled:", heartbeat:is_enabled())
end, { description = "Toggle heartbeat timer" })

local fast = false
hl.bind(mod .. " + CTRL + SHIFT + H", function()
    fast = not fast
    heartbeat:set_timeout(fast and 10000 or 60000)
end, { description = "Switch heartbeat interval" })

--------------------------------------------------------------------------------
-- 4. All 16 Firing Events (`hl.on`)
--------------------------------------------------------------------------------
-- Remember: never call hl.get_* at top level during startup; wait for `hyprland.start`.

local subs = {}

subs[#subs + 1] = hl.on("hyprland.start", function()
    print("event: hyprland.start (monitors=" .. #hl.get_monitors() .. ")")
end)

subs[#subs + 1] = hl.on("hyprland.shutdown", function()
    print("event: hyprland.shutdown")
end)

subs[#subs + 1] = hl.on("config.reloaded", function()
    print("event: config.reloaded (hl.version=" .. hl.version() .. ")")
end)

subs[#subs + 1] = hl.on("config.unload", function()
    print("event: config.unload")
end)

-- Change active border color and show a persistent HUD toast while inside a submap
local submap_toast = nil
subs[#subs + 1] = hl.on("keybinds.submap", function(name)
    local colors = {
        [""] = "#89b4fa",
        resize = "#f9e2af",
        leader = "#a6e3a1",
    }
    hl.config({ general = { col = { active_border = colors[name] or "#f38ba8" } } })

    if submap_toast and submap_toast:is_alive() then
        submap_toast:dismiss()
        submap_toast = nil
    end
    if name ~= "" then
        submap_toast = hl.notification.create({
            text = "Submap: " .. name,
            duration = 60000,
            icon = "info",
            color = colors[name] or "#f38ba8",
        })
        if submap_toast then
            -- Keep the banner pinned until the submap exits (released automatically on reload/GC)
            submap_toast:pause()
        end
    end
end)

-- Dismiss all active HUD notifications on demand
hl.bind(mod .. " + CTRL + Backslash", function()
    for _, n in ipairs(hl.notification.get()) do
        n:dismiss()
    end
end, { description = "Dismiss all HUD notifications" })

subs[#subs + 1] = hl.on("monitor.focused", function(mon)
    print("event: monitor.focused", mon.id, mon.name)
end)

subs[#subs + 1] = hl.on("monitor.added", function(mon)
    print("event: monitor.added", mon.id, mon.name)
end)

subs[#subs + 1] = hl.on("monitor.removed", function(mon)
    -- Previous fields like `mon.name` are only readable inside this callback.
    print("event: monitor.removed", mon.name)
end)

subs[#subs + 1] = hl.on("window.open", function(win)
    print("event: window.open", win.class, win.title)
end)

subs[#subs + 1] = hl.on("window.close", function(win)
    -- Last known fields are only readable inside this callback.
    print("event: window.close", win.class, win.title)
end)

subs[#subs + 1] = hl.on("window.minimize", function(win, minimized)
    -- Note: native macOS fullscreen also fires minimized=true with win.fullscreen == 2
    if minimized and win.fullscreen == 2 then
        print("event: native fullscreen entered", win.class)
    else
        print("event: window.minimize", win.class, minimized)
    end
end)

subs[#subs + 1] = hl.on("window.move_to_workspace", function(win, ws)
    print("event: window.move_to_workspace", win.class, "->", ws.name)
end)

subs[#subs + 1] = hl.on("window.pin", function(win)
    print("event: window.pin", win.class, "pinned=" .. tostring(win.pinned))
end)

subs[#subs + 1] = hl.on("window.active", function(win, reason)
    -- `win` may be nil (e.g. popup open or empty monitor); `reason`: 1 = follow_mouse, 0 = other
    local who = win and win.class or "nil"
    if reason == 1 then
        print("event: window.active (hover)", who)
    end
end)

subs[#subs + 1] = hl.on("workspace.active", function(ws)
    print("event: workspace.active", ws.name, "on", ws.monitor and ws.monitor.name or "?")
end)

subs[#subs + 1] = hl.on("workspace.special_active", function(ws, mon)
    -- `ws` is nil when the special workspace closes
    print("event: workspace.special_active", ws and ws.name or "closed", "on", mon.name)
end)

-- Every handle in `subs` can be dropped later with `:remove()` (`:is_active()` tells).

--------------------------------------------------------------------------------
-- 5. Core Navigation Bindings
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
hl.bind(mod .. " + mouse:0", hl.dsp.window.drag(), { mouse = true })
hl.bind(mod .. " + mouse:1", hl.dsp.window.resize(), { mouse = true })
