-- meguribar built-in config. Copy it to ~/.config/meguribar/meguribar.lua to
-- change it; the bar reloads on save.

bar.config({
  position = "top",
  anchor = "visible",
  height = 32,
  margin = { top = 4, left = 8, right = 8, bottom = 0 },
  font = { family = "SF Pro Text", size = 12, weight = "medium" },
  env = { PATH = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin" },
})

local DIM = "#ffffff88"
local HOVER = "#ffffff18"
local ACTIVE = "#ffffff28"

-- Workspaces of this monitor; the shown one is highlighted.
local workspaces = bar.widget({
  subscribe = { "wm.workspace.*", "wm.monitor.*", "wm.window.open", "wm.window.close",
    "wm.window.move_to_workspace", "wm.state.reset", "wm.connected", "wm.disconnected" },
  render = function(ctx)
    if not ctx.monitor then return nil end
    local items = {}
    for _, ws in ipairs(ctx.wm.workspaces_on(ctx.monitor.uuid)) do
      if ws.kind == "number" and (ws.shown or ws.window_count > 0) then
        local active = ws.shown
        items[#items + 1] = bar.box({
          id = "ws-" .. ws.id,
          padding = { x = 8, y = 3 },
          radius = 8,
          bg = active and ACTIVE or "#00000000",
          hover_style = { bg = HOVER },
          transition = { duration = 0.12 },
          on_click = function()
            wm.dispatch("focus", { workspace = ws.id })
          end,
          bar.text(ws.name, {
            color = active and "#ffffff" or DIM,
            weight = active and "semibold" or "regular",
            tabular = true,
          }),
        })
      end
    end
    if #items == 0 then
      items[1] = bar.text(ctx.wm.connected and "–" or "MeguriWM", { color = DIM })
    end
    return bar.row({
      gap = 2,
      padding = { x = 4, y = 2 },
      radius = 12,
      backdrop = "glass",
      align_items = "center",
      children = items,
    })
  end,
})

-- The focused window's app icon and title.
local title = bar.widget({
  per_monitor = false,
  subscribe = { "wm.window.*", "wm.app.active", "wm.state.reset", "wm.disconnected" },
  render = function(ctx)
    local w = ctx.wm.focused_window
    if not ctx.wm.connected or not w then return nil end
    return bar.row({
      gap = 6,
      padding = { x = 10, y = 4 },
      radius = 12,
      backdrop = "glass",
      align_items = "center",
      flex_shrink = 1,
      min_width = 0,
      bar.icon("app:" .. w.pid, { size = 14 }),
      bar.text(w.title ~= "" and w.title or w.class, { ellipsis = true, max_width = 360 }),
    })
  end,
})

-- The active submap, when inside one.
local submap = bar.widget({
  per_monitor = false,
  subscribe = { "wm.keybinds.submap", "wm.state.reset", "wm.disconnected" },
  render = function(ctx)
    local name = ctx.wm.submap
    if not ctx.wm.connected or name == nil or name == "" then return nil end
    return bar.text(name, {
      padding = { x = 8, y = 4 },
      radius = 10,
      bg = "#ff9f0acc",
      color = "#000000",
      weight = "semibold",
    })
  end,
})

local volume = bar.widget({
  per_monitor = false,
  subscribe = { "sys.audio" },
  render = function(ctx)
    local a = ctx.sys.audio
    local sym
    if a.muted or a.percent == 0 then
      sym = "sf:speaker.slash.fill"
    elseif a.percent == nil then
      -- No volume to show (a USB DAC with a fixed level, say).
      sym = "sf:speaker.fill"
    elseif a.percent < 34 then
      sym = "sf:speaker.wave.1.fill"
    elseif a.percent < 67 then
      sym = "sf:speaker.wave.2.fill"
    else
      sym = "sf:speaker.wave.3.fill"
    end
    return bar.row({
      id = "volume",
      gap = 4,
      padding = { x = 6, y = 2 },
      radius = 8,
      align_items = "center",
      hover_style = { bg = HOVER },
      transition = 0.12,
      on_click = function() sys.audio.toggle_mute() end,
      on_scroll = function(ev)
        -- The same finger motion means the same change with natural scrolling.
        local steps = ev.inverted and -ev.steps or ev.steps
        if a.settable and steps ~= 0 then
          sys.audio.step(steps * 5)
        end
      end,
      bar.icon(sym, { size = 13 }),
      bar.text(a.percent and string.format("%d%%", a.percent) or "--", { tabular = true }),
    })
  end,
})

local battery = bar.widget({
  per_monitor = false,
  subscribe = { "sys.battery" },
  render = function(ctx)
    local b = ctx.sys.battery
    if b == nil then return nil end
    local pct = math.floor(b.percent + 0.5)
    local sym
    if b.charging or b.plugged_in then
      sym = "sf:battery.100.bolt"
    elseif pct >= 88 then
      sym = "sf:battery.100"
    elseif pct >= 63 then
      sym = "sf:battery.75"
    elseif pct >= 38 then
      sym = "sf:battery.50"
    elseif pct >= 13 then
      sym = "sf:battery.25"
    else
      sym = "sf:battery.0"
    end
    local color = (pct <= 15 and not b.charging) and "#ff453a" or nil
    if ctx.sys.low_power_mode then color = "#ffd60a" end
    return bar.row({
      gap = 4,
      padding = { x = 6, y = 2 },
      align_items = "center",
      bar.icon(sym, { size = 15, color = color }),
      bar.text(string.format("%d%%", pct), { tabular = true }),
    })
  end,
})

local clock = bar.widget({
  per_monitor = false,
  subscribe = { "sys.clock.minute" },
  render = function(ctx)
    return bar.text(bar.format_time(ctx.sys.clock.unix, "E M/d HH:mm"), {
      padding = { x = 6, y = 2 },
      tabular = true,
    })
  end,
})

bar.layout(function(monitor)
  return {
    left = bar.row({ gap = 8, align_items = "center", workspaces, title, submap }),
    right = bar.row({
      gap = 2,
      padding = { x = 4, y = 2 },
      radius = 12,
      backdrop = "glass",
      align_items = "center",
      volume,
      battery,
      clock,
    }),
  }
end)
