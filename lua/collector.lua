local args = rex.args or {}
local LABEL = 'rex-monitor'
local interval = tonumber(args.interval) or 2
local lease = tonumber(args.lease) or 6
local json = rex.json

local out = args.events and args.events ~= '' and io.open(args.events, 'w') or nil
local gone = false
local function emit(t)
  if gone then return end
  local line = json.encode(t)
  if not out then return print(line) end
  local ok = pcall(function() assert(out:write(line, '\n')); assert(out:flush()) end)
  if not ok then gone = true end
end

local function read_file(path)
  if not path or path == '' then return nil end
  local f = io.open(path, 'r')
  if not f then return nil end
  local s = f:read('*a')
  f:close()
  return s
end

local PROBE = read_file(args.probe)
if not PROBE then
  emit({ t = 'fatal', err = 'probe script not readable: ' .. tostring(args.probe) })
  return
end

local names = {}
if args.hosts and args.hosts ~= '' then
  for h in string.gmatch(args.hosts, '[^,%s]+') do names[#names + 1] = h end
else
  local ok, list = pcall(rex.servers)
  if ok and type(list) == 'table' then names = list end
end
if #names == 0 then
  emit({ t = 'fatal', err = 'no hosts: register hosts with `rex hosts add`' })
  return
end

local ctl = { quit = false, paused = false, detail = nil, beat = 0 }
local beat_seen, beat_at = nil, os.time()
local orphan_after = math.max(8, interval * 4)
local function load_ctl()
  local s = read_file(args.ctl)
  if not s or s == '' then
    ctl.quit = args.ctl ~= nil and args.ctl ~= ''
    return
  end
  local ok, t = pcall(json.decode, s)
  if ok and type(t) == 'table' then ctl = t end
  if ctl.beat ~= beat_seen then
    beat_seen, beat_at = ctl.beat, os.time()
  elseif args.ctl and os.time() - beat_at > orphan_after then
    ctl.quit = true
  end
end

local hosts = {}
for _, name in ipairs(names) do
  hosts[#hosts + 1] = { name = name, state = 'connecting', fails = 0, next_try = 0, seq = -1 }
end

local function call(h, method, params)
  local ok, r, err = pcall(h.srv.call, method, params)
  if not ok then return nil, tostring(r) end
  if r == nil then return nil, tostring(err) end
  return r
end

local function set_state(h, state, err)
  if h.state ~= state or err then
    h.state = state
    emit({ t = 'state', host = h.name, state = state, err = err })
  end
end

local function fail(h, err)
  h.fails = h.fails + 1
  h.sid, h.bid = nil, nil
  local delay = math.min(60, 2 ^ math.min(h.fails, 6))
  h.next_try = os.time() + delay
  set_state(h, 'offline', err)
end

local function gc(h)
  local list = call(h, 'session.list', {})
  if not list or not list.sessions then return end
  for _, s in ipairs(list.sessions) do
    if s.label == LABEL and s.session_id ~= h.sid then
      call(h, 'session.attach', { session_id = s.session_id })
      local b = call(h, 'session.list_blocks', { session_id = s.session_id })
      if b and #(b.blocks or {}) == 0 then
        call(h, 'session.destroy', { session_id = s.session_id })
      end
    end
  end
end

local function poke(h)
  local text = (ctl.detail == h.name) and 'd\n' or '\n'
  return call(h, 'block.event', { session_id = h.sid, block_id = h.bid,
    event = { type = 'paste', payload = { text = text } } })
end

local function new_block(h)
  local b, err = call(h, 'session.new_block', {
    session_id = h.sid, flavor = 'com.superlogical.terminal.shell', label = 'rex-monitor-probe',
    options = { shell = 'none', command = { 'bash', '-c', PROBE, 'rexmon', tostring(lease) } },
  })
  if not b or not b.block_id then return nil, err end
  h.bid = b.block_id
  return true
end

local function setup(h)
  if not h.srv then
    local ok, srv = pcall(rex.server, h.name)
    if not ok or not srv then return fail(h, 'unknown host: ' .. tostring(srv)) end
    h.srv = srv
  end
  if os.time() >= (h.gc_at or 0) then gc(h); h.gc_at = os.time() + 30 end
  if not h.sid then
    local s, err = call(h, 'session.create', { label = LABEL })
    if not s then return fail(h, err) end
    h.sid = s.session_id
    call(h, 'session.attach', { session_id = h.sid })
  end
  if not h.meta_done then
    local v = call(h, 'server.version', {})
    if v then
      emit({ t = 'meta', host = h.name, version = v.rex_version, rev = v.api_revision })
      h.meta_done = true
    end
  end
  local ok, err = new_block(h)
  if not ok then return fail(h, err) end
  poke(h)
end

local function release(h)
  if h.sid then call(h, 'session.destroy', { session_id = h.sid }) end
  h.sid, h.bid, h.seq = nil, nil, -1
end

local function tick(h)
  if ctl.paused then
    if h.sid then release(h); set_state(h, 'paused') end
    return
  end
  if os.time() < h.next_try then return end
  if h.srv and h.bid and os.time() >= (h.gc_at or 0) then gc(h); h.gc_at = os.time() + 30 end
  if not h.bid then return setup(h) end
  local r, err = call(h, 'block.method', { session_id = h.sid, block_id = h.bid,
    method = 'format', args = { format = 'text', unwrap = true, trim = true } })
  if not r then
    h.bid = nil
    h.fails = h.fails + 1
    if h.fails >= 3 then return fail(h, err) end
    return
  end
  local body = r.content or ''
  local seq = tonumber(string.match(body, 'END (%d+)'))
  if seq and seq ~= h.seq then
    h.seq = seq
    h.fails = 0
    set_state(h, 'online')
    emit({ t = 'frame', host = h.name, body = body })
  end
  if not poke(h) then h.bid = nil end
end

local function shutdown()
  for _, h in ipairs(hosts) do release(h) end
  emit({ t = 'bye' })
  rex.stop()
end

emit({ t = 'hello', hosts = names, interval = interval })
for _, h in ipairs(hosts) do emit({ t = 'state', host = h.name, state = 'connecting' }) end

rex.every(interval, function()
  load_ctl()
  if ctl.quit or gone then return shutdown() end
  for _, h in ipairs(hosts) do
    local ok, err = pcall(tick, h)
    if not ok then fail(h, tostring(err)) end
  end
end)
