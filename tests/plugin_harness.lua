-- Test action routing without touching the user's Rex sessions or config.
local plugin = dofile((arg[1] or ".") .. "/lua/resource_monitor.lua")
local actions, bindings, events = {}, {}, {}
local function log(kind, data)
  events[#events + 1] = { kind, data }
  return { ok = true }
end
local pick, snap
rex = {
  action = function(a)
    assert(type(a.keywords) == "string")
    actions[a.name] = a.run
  end,
  bind = function(key, action) bindings[key] = action end,
  layout = { block = function(block) return { block = block } end },
  session = {
    new_layer = function(p) return log("layer", p) end,
    new_window = function(p) return log("tab", p) end,
  },
  exec = function(argv, opts)
    if argv[1] == "uname" then return { stdout = "Darwin" } end
    assert(argv[1] == "/path/to/rex" and argv[2] == "new" and argv[#argv] == "/my monitor")
    assert(opts.env.REX_SERVER == "" and opts.env.REX_BLOCK == "")
    log("local", argv)
    return { ok = true, stdout = "local" }
  end,
  json = { decode = function(s)
    if s == "local" then return { session_id = "new-local" } end
    assert(s == "snapshot")
    return snap
  end },
  client = { queue = function(name, args) log(name, args.session_id) end },
  servers = function() return { "s15", "s2" } end,
  ui = { pick = function(args) log("pick", args.items); return pick, "cancelled" end },
  server = function(name)
    assert(name == "s2")
    return { call = function(method, args)
      assert(method == "session.create" and args.label == name)
      local block = args.initial_windows[1].layout.block
      assert(block.flavor == "com.superlogical.terminal.shell" and not block.options)
      log("shell", name)
      return { session_id = "new-s2" }
    end }
  end,
}
plugin.setup({ bin = "/my monitor", rex = "/path/to/rex" })
assert(bindings["ctrl+b>m"] == "rex_monitor_open")
assert(bindings["ctrl+b>shift+m"] == "rex_monitor_pick")
local ctx = { session_id = "local" }
actions.rex_monitor_open(ctx)
actions.rex_monitor_tab(ctx)
assert(events[1][1] == "layer" and events[1][2].layout.block.options.command[1] == "/my monitor")
assert(events[2][1] == "tab" and events[2][2].session_id == "local")
for _, context in ipairs({ {}, {server = "s2", session_id = "remote"} }) do
  events = {}
  actions.rex_monitor_open(context)
  assert(events[1][1] == "local" and events[2][1] == "session.select" and events[2][2] == "new-local")
end
local open, getenv = io.open, os.getenv
os.getenv = function(key)
  if key ~= "OS" then return getenv(key) end
end
io.open = function(path)
  assert(path:match("/Library/Caches/rex%-monitor/snapshot.json$"))
  return { read = function() return "snapshot" end, close = function() end }
end
events = {}
snap = { updated_at = os.time() - 60, hosts = {{ name = "s2", status = "online", cpu = 55 }} }
actions.rex_monitor_pick()
assert(#events == 1 and events[1][2][1].detail:match("Stale"))
snap.updated_at, pick = os.time(), "s2"
actions.rex_monitor_pick()
assert(events[2][2][1].detail:find("55%", 1, true))
assert(events[3][1] == "shell" and events[4][2] == "new-s2")
io.open = open
bindings = {}
plugin.setup({ keys = { open = false, pick = false, tab = "ctrl+t" } })
assert(not bindings["ctrl+b>m"] and not bindings["ctrl+b>shift+m"] and bindings["ctrl+t"] == "rex_monitor_tab")
print("ok   plugin actions, local and remote routing, snapshot freshness, bindings")

-- Installed config actions may have an empty in-process registry.
rex.servers = function() return {} end
rex.exec = function(argv)
  if argv[1] == "uname" then return {stdout = "Darwin"} end
  assert(argv[1] == "/path/to/rex")
  if argv[2] == "hosts" then return {ok=true, stdout="registry"} end
  assert(argv[2] == "-S" and argv[3] == "s2" and argv[4] == "new")
  return {ok=true, stdout="remote"}
end
rex.json.decode = function(s)
  if s == "registry" then return {hosts={{host={label="s2"}},{host={label="s2"}}}} end
  if s == "remote" then return {session_id="fallback-s2"} end
  return snap
end
plugin.setup({rex="/path/to/rex"})
events = {}
actions.rex_monitor_pick()
assert(#events[1][2] == 1 and events[1][2][1].id == "s2")
assert(events[2][1] == "session.select" and events[2][2] == "fallback-s2")
print("ok   installed action host discovery and shell fallback")

-- Windows runs programs directly, preserving paths with spaces as single arguments.
local cache = [[C:\Users\개발 팀\AppData\Local]]
local cli = [[C:\Program Files\Rex\rex.exe]]
local bin = [[C:\Users\개발 팀\rex-monitor.exe]]
os.getenv = function(key)
  if key == "OS" then return "Windows_NT" end
  if key == "LOCALAPPDATA" then return cache end
  return getenv(key)
end
io.open = function(path)
  assert(path == cache .. "/rex-monitor/snapshot.json")
  return { read = function() return "snapshot" end, close = function() end }
end
rex.exec = function(argv)
  assert(argv[1] == cli)
  if argv[2] == "hosts" then return {ok=true, stdout="registry"} end
  assert(argv[2] == "new" and argv[#argv] == bin)
  return {ok=true, stdout="remote"}
end
events, pick = {}, nil
plugin.setup({rex=cli, bin=bin})
actions.rex_monitor_tab(ctx)
assert(events[1][2].layout.block.options.command[1] == bin)
actions.rex_monitor_open({server="remote"})
assert(events[2][1] == "session.select")
actions.rex_monitor_pick()
assert(events[3][2][1].detail:find("55%", 1, true))
io.open, os.getenv = open, getenv
print("ok   Windows executable paths, snapshot lookup and host picker")
