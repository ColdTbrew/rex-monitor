local M = {}

local SHELL = "com.superlogical.terminal.shell"

local function cache_path()
  local home = os.getenv("HOME") or ""
  local xdg = os.getenv("XDG_CACHE_HOME")
  if xdg and xdg ~= "" then return xdg .. "/rex-monitor/snapshot.json" end
  if rex.exec({ "uname" }).stdout:match("Darwin") then
    return home .. "/Library/Caches/rex-monitor/snapshot.json"
  end
  return home .. "/.cache/rex-monitor/snapshot.json"
end

local function read_snapshot()
  local f = io.open(cache_path(), "r")
  if not f then return nil end
  local s = f:read("*a")
  f:close()
  local ok, t = pcall(rex.json.decode, s)
  if ok and type(t) == "table" then return t end
end

local function pct(v)
  if type(v) ~= "number" then return "  –" end
  return string.format("%3d%%", math.floor(v + 0.5))
end

local function host_items(snap)
  local items = {}
  local by_name = {}
  for _, h in ipairs((snap and snap.hosts) or {}) do by_name[h.name] = h end
  for _, name in ipairs(rex.servers()) do
    local h = by_name[name]
    local dot = (h and h.status == "online") and "●" or "○"
    local detail = h and string.format("cpu%s  mem%s  gpu%s", pct(h.cpu), pct(h.mem), pct(h.gpu)) or "no data"
    items[#items + 1] = {
      id = name,
      title = dot .. " " .. name,
      subtitle = h and h.summary or nil,
      detail = detail,
      icon = "server",
    }
  end
  return items
end

local function jump(name)
  local srv = rex.server(name)
  local s, err = srv.call("session.create", { label = name })
  if not s then error(err, 0) end
  srv.call("session.attach", { session_id = s.session_id })
  local _, werr = srv.call("session.new_window", {
    session_id = s.session_id,
    layout = rex.layout.block({ flavor = SHELL }),
  })
  if werr then error(werr, 0) end
  rex.client.queue("session.select", { session_id = s.session_id })
end

function M.setup(opts)
  opts = opts or {}
  local bin = opts.bin or "rex-monitor"
  local bounds = opts.bounds or { 0.06, 0.06, 0.88, 0.88 }

  rex.action({
    name = "rex_monitor_open",
    title = "Resource Monitor",
    keywords = { "monitor", "cpu", "gpu", "hosts" },
    run = function(ctx)
      local _, err = rex.session.new_layer({
        bounds = bounds,
        focus = true,
        layout = rex.layout.block({ flavor = SHELL, options = { shell = "none", command = { bin } } }),
      })
      if err then error(err, 0) end
    end,
  })

  rex.action({
    name = "rex_monitor_tab",
    title = "Resource Monitor in a Tab",
    run = function(ctx)
      local _, err = rex.session.new_window({
        window_label = "monitor",
        layout = rex.layout.block({ flavor = SHELL, options = { shell = "none", command = { bin } } }),
      })
      if err then error(err, 0) end
    end,
  })

  rex.action({
    name = "rex_monitor_pick",
    title = "Jump to Host…",
    run = function(ctx)
      local name = rex.ui.pick({
        title = "Jump to host",
        placeholder = "Filter hosts",
        items = host_items(read_snapshot()),
      })
      if name then jump(name) end
    end,
  })

  local keys = opts.keys or {}
  if keys.open ~= false then rex.bind(keys.open or "ctrl+b>m", "rex_monitor_open") end
  if keys.tab then rex.bind(keys.tab, "rex_monitor_tab") end
  if keys.pick ~= false then rex.bind(keys.pick or "ctrl+b>shift+m", "rex_monitor_pick") end
end

return M
