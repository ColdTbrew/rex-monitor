local root, script = arg[1], arg[2]
local lib = dofile(root .. '/fake_rex_lib.lua')
local args = {}
for i = 3, #arg do
  local k, v = arg[i]:match('^([%w_]+)=(.*)$')
  if k then args[k] = v end
end
local servers = {}
local stopped, every = false, nil
rex = {
  args = args,
  json = { encode = lib.encode, decode = lib.decode },
  server = function(name)
    servers[name] = servers[name] or lib.new_server({ profile = name })
    return servers[name]
  end,
  servers = function() return { 's15', 's2', 's6' } end,
  sleep = function(sec) os.execute('sleep ' .. sec) end,
  stop = function() stopped = true end,
  every = function(iv, fn) every = { iv = iv, fn = fn } end,
}
assert(loadfile(script))()
while every and not stopped do
  every.fn()
  if not stopped then os.execute('sleep ' .. every.iv) end
end
