local M = {}
local SHELL = "com.superlogical.terminal.shell"

local function read_snapshot()
  local home = os.getenv("HOME") or ""
  local cache = os.getenv("XDG_CACHE_HOME") or ""
  if os.getenv("OS") == "Windows_NT" then
    cache = os.getenv("LOCALAPPDATA")
    if not cache or cache == "" then return end
  elseif rex.exec({ "uname" }).stdout:match("Darwin") then
    cache = home .. "/Library/Caches"
  elseif cache:sub(1, 1) ~= "/" then
    cache = home .. "/.cache"
  end
  local f = io.open(cache .. "/rex-monitor/snapshot.json", "r")
  if not f then return end
  local data = f:read("*a")
  f:close()
  local ok, snap = pcall(rex.json.decode, data)
  if ok and type(snap) == "table" and type(snap.hosts) == "table" then return snap end
end

local function pct(v)
  return type(v) == "number" and string.format("%.0f%%", v) or "–"
end

local function host_items(cli)
  local snap = read_snapshot()
  local age = snap and type(snap.updated_at) == "number" and os.time() - snap.updated_at
  local fresh = age and age >= 0 and age <= 15
  local by_name, items = {}, {}
  for _, h in ipairs((snap and snap.hosts) or {}) do
    if type(h) == "table" and type(h.name) == "string" then by_name[h.name] = h end
  end
  local hosts = rex.servers()
  -- Config actions can lack the server registry available to CLI scripts.
  local fallback = #hosts == 0
  if fallback then
    local list = rex.exec({ cli, "hosts", "list", "--json" }, { timeout = 5 })
    if not list.ok then error(list.stderr, 0) end
    local seen = {}
    for _, entry in ipairs(rex.json.decode(list.stdout).hosts or {}) do
      local label = entry.host.label
      if label ~= "" and not seen[label] then
        hosts[#hosts + 1], seen[label] = label, true
      end
    end
  end
  local function key(name)
    return (name:lower():gsub("%d+", function(n) return string.format("%04d", #n) .. n end))
  end
  table.sort(hosts, function(a, b) return key(a) < key(b) end)
  for _, name in ipairs(hosts) do
    local h = by_name[name]
    local dot = (fresh and h and h.status == "online") and "●" or "○"
    local detail = "No data"
    if h and fresh then
      detail = string.format("CPU %s  MEM %s  GPU %s", pct(h.cpu), pct(h.mem), pct(h.gpu))
    elseif h then
      detail = age and age > 0 and string.format("Stale · %ds ago", age) or "Stale"
    end
    items[#items + 1] = {
      id = name, title = dot .. " " .. name, detail = detail,
      subtitle = h and fresh and h.summary or nil,
    }
  end
  return items, fallback
end

local function select_session(s)
  rex.client.queue("session.select", { session_id = s.session_id })
end

local function jump(name)
  local srv = rex.server(name)
  -- Create the shell atomically so a failed launch leaves no empty session.
  local session, err = srv.call("session.create", {
    label = name,
    initial_windows = {{ layout = rex.layout.block({ flavor = SHELL }) }},
  })
  if not session then error(err, 0) end
  select_session(session)
end

function M.setup(opts)
  opts = opts or {}
  local bin = opts.bin or "rex-monitor"
  local bounds = opts.bounds or { 0.06, 0.06, 0.88, 0.88 }

  local function open(ctx, floating)
    -- A bound action can target a remote session. Never pass a local binary
    -- path to its server. Start a dedicated session through the local CLI.
    if ctx.server ~= nil or not ctx.session_id then
      local result = rex.exec({
        opts.rex or "rex", "new", "--window", "monitor", "--json", "--shell=none", "--", bin,
      }, { env = { REX_SERVER = "", REX_BLOCK = "", REX_CLIENT = "" }, timeout = 15 })
      if not result.ok then error(result.stderr, 0) end
      return select_session(rex.json.decode(result.stdout))
    end
    local params = {
      session_id = ctx.session_id, focus = true,
      layout = rex.layout.block({ flavor = SHELL, options = { shell = "none", command = { bin } } }),
    }
    local result, err
    if floating then
      params.bounds = bounds
      result, err = rex.session.new_layer(params)
    else
      params.window_label = "monitor"
      result, err = rex.session.new_window(params)
    end
    if not result then error(err, 0) end
    return result
  end

  rex.action({
    name = "rex_monitor_open", title = "Rex Monitor",
    keywords = "monitor cpu gpu hosts dashboard",
    run = function(ctx) return open(ctx, true) end,
  })
  rex.action({
    name = "rex_monitor_tab", title = "Rex Monitor in a Tab",
    keywords = "monitor tab window",
    run = function(ctx) return open(ctx, false) end,
  })
  rex.action({
    name = "rex_monitor_pick", title = "Rex Monitor: Jump to Host…",
    keywords = "monitor host shell",
    run = function()
      local cli = opts.rex or "rex"
      local items, fallback = host_items(cli)
      if #items == 0 then error("No hosts registered. See rex hosts add --help.", 0) end
      local name, reason, detail = rex.ui.pick({
        title = "Jump to host", placeholder = "Filter hosts", items = items,
      })
      if name and fallback then
        local result = rex.exec({ cli, "-S", name, "new", "--json" }, { timeout = 15 })
        if not result.ok then error(result.stderr, 0) end
        return select_session(rex.json.decode(result.stdout))
      end
      if name then return jump(name) end
      if reason and reason ~= "cancelled" then error(detail or reason, 0) end
    end,
  })

  local keys = opts.keys or {}
  if keys.open ~= false then rex.bind(keys.open or "ctrl+b>m", "rex_monitor_open") end
  if keys.tab then rex.bind(keys.tab, "rex_monitor_tab") end
  if keys.pick ~= false then rex.bind(keys.pick or "ctrl+b>shift+m", "rex_monitor_pick") end
end

return M
