local args = rex.args or {}
local LABEL, PROBE_LABEL = 'rex-monitor', 'rex-monitor-probe'
local interval = tonumber(args.interval) or 2
local lease = math.max(6, 3 * interval)
local keep_every = math.max(1, math.floor(lease / (2 * interval)))
local hung_after = math.ceil(2 * lease / interval) + 1
local beat_limit = math.ceil(math.max(15, 4 * interval) / interval)
local GC_EVERY = 30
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

local ctl = { quit = false, paused = false, detail = nil }
local beat_seen, beat_stale = nil, 0
local function load_ctl(grace)
  if not args.ctl or args.ctl == '' then return end
  local s = read_file(args.ctl)
  if not s or s == '' then ctl.quit = true return end
  local ok, t = pcall(json.decode, s)
  if not ok or type(t) ~= 'table' then return end
  if args.nonce and t.nonce ~= args.nonce then ctl.quit = true return end
  ctl = t
  if t.beat ~= beat_seen then
    beat_seen, beat_stale = t.beat, 0
  elseif not grace then
    beat_stale = beat_stale + 1
    if beat_stale >= beat_limit then ctl.quit = true end
  end
end

local hosts = {}
for _, name in ipairs(names) do
  hosts[#hosts + 1] = {
    name = name, state = 'connecting', fails = 0, next_try = 0, seq = -1, still = 0,
    since_poke = 0, mode = 'n', created = {}, gc_prev = {}, gc_at = 0, rev = nil,
  }
end

local function raw_call(h, method, params)
  local ok, r, err = pcall(h.srv.call, method, params)
  if not ok then return nil, tostring(r) end
  if r == nil then return nil, tostring(err) end
  return r
end

local function call(h, method, params)
  local r, err = raw_call(h, method, params)
  if r == nil and h.sid and tostring(err):find('not attached', 1, true) then
    raw_call(h, 'session.attach', { session_id = h.sid })
    r, err = raw_call(h, method, params)
  end
  return r, err
end

local function set_state(h, state, err)
  if h.state ~= state or err then
    h.state = state
    emit({ t = 'state', host = h.name, state = state, err = err })
  end
end

local function fail(h, err)
  h.fails = h.fails + 1
  if h.sid then raw_call(h, 'session.destroy', { session_id = h.sid }) end
  h.sid, h.bid, h.seq = nil, nil, -1
  local delay = math.min(60, 2 ^ math.min(h.fails, 6))
  h.next_try = os.time() + delay + math.random() * delay * 0.2
  set_state(h, 'offline', err)
end

local function list_of(r, key)
  if type(r) ~= 'table' then return nil end
  if type(r[key]) == 'table' then return r[key] end
  if r[1] ~= nil then return r end
  return {}
end

local function last_seq(text)
  return tonumber(string.match(text or '', 'END (%d+)%s*$'))
end

local function read_block(h, sid, bid)
  return raw_call(h, 'block.method', { session_id = sid, block_id = bid, method = 'format', args = { format = 'text' } })
end

local function fingerprint(h, sid)
  if not raw_call(h, 'session.attach', { session_id = sid }) then return nil end
  local blocks = list_of(raw_call(h, 'session.list_blocks', { session_id = sid }), 'blocks')
  if not blocks then return nil end
  if #blocks == 0 then return 'empty' end
  local parts = {}
  for _, b in ipairs(blocks) do
    if b.label ~= PROBE_LABEL then return nil end
    local bid = b.block_id or b.id
    local r = bid and read_block(h, sid, bid)
    parts[#parts + 1] = tostring(bid) .. '=' .. tostring(r and last_seq(r.content))
  end
  table.sort(parts)
  return table.concat(parts, ',')
end

local function gc(h)
  h.gc_at = os.time() + GC_EVERY
  local sessions = list_of(raw_call(h, 'session.list', {}), 'sessions')
  if not sessions then return end
  local now, seen = os.time(), {}
  for _, s in ipairs(sessions) do
    local sid = s.session_id or s.id
    if s.label == LABEL and sid and not h.created[sid] then
      local fp = fingerprint(h, sid)
      if fp then
        local prev = h.gc_prev[sid]
        if prev and prev.fp == fp and now - prev.at >= GC_EVERY then
          raw_call(h, 'session.destroy', { session_id = sid })
        elseif prev and prev.fp == fp then
          seen[sid] = prev
        else
          seen[sid] = { fp = fp, at = now }
        end
      end
    end
  end
  h.gc_prev = seen
  if h.sid then raw_call(h, 'session.attach', { session_id = h.sid }) end
end

local function send(h, text)
  h.since_poke = 0
  return call(h, 'block.event', { session_id = h.sid, block_id = h.bid,
    event = { type = 'paste', payload = { text = text } } })
end

local function new_block(h)
  local b, err = call(h, 'session.new_block', {
    session_id = h.sid, flavor = 'com.superlogical.terminal.shell', label = PROBE_LABEL,
    options = { shell = 'none', command = { 'bash', '-c', PROBE, 'rexmon', tostring(lease), tostring(interval) } },
  })
  if not b or not b.block_id then return nil, err end
  h.bid, h.seq, h.still, h.mode, h.since_poke, h.lease = b.block_id, -1, 0, 'n', 0, lease
  return true
end

local function read_frame(h)
  local r, err = read_block(h, h.sid, h.bid)
  if not r then return nil, err end
  local body = r.content or ''
  local seq = last_seq(body)
  if not seq or seq == h.seq then
    h.still = h.still + 1
    return true
  end
  if seq < h.seq then return nil, 'frame number went back' end
  h.seq, h.still, h.fails = seq, 0, 0
  set_state(h, 'online')
  emit({ t = 'frame', host = h.name, block = h.bid, body = body })
  return true
end

local function meta(h)
  local v = raw_call(h, 'server.version', {})
  if type(v) ~= 'table' then return end
  local rev = v.api_revision or v.revision
  if h.rev == nil or rev ~= h.rev then
    h.rev = rev
    emit({ t = 'meta', host = h.name, version = v.rex_version or v.version, rev = rev })
  end
end

local function setup(h)
  if not h.srv then
    local ok, srv = pcall(rex.server, h.name)
    if not ok or not srv then return fail(h, 'unknown host: ' .. tostring(srv)) end
    h.srv = srv
  end
  set_state(h, 'connecting')
  if os.time() >= h.gc_at then gc(h) end
  if not h.sid then
    local s, err = raw_call(h, 'session.create', { label = LABEL })
    if not s or not s.session_id then return fail(h, err) end
    h.sid = s.session_id
    h.created[h.sid] = true
    local ok, aerr = raw_call(h, 'session.attach', { session_id = h.sid })
    if not ok then return fail(h, aerr) end
  end
  meta(h)
  local ok, err = new_block(h)
  if not ok then return fail(h, err) end
  pcall(rex.sleep, 0.3)
  read_frame(h)
  pcall(rex.sleep, 1.0)
  read_frame(h)
end

local function release(h)
  if h.sid then raw_call(h, 'session.destroy', { session_id = h.sid }) end
  h.sid, h.bid, h.seq = nil, nil, -1
end

local function tick(h)
  if ctl.paused then
    if h.sid then release(h) end
    set_state(h, 'paused')
    return
  end
  if not h.bid then return setup(h) end
  if os.time() >= h.gc_at then gc(h) end
  local ok, err = read_frame(h)
  if not ok or h.still >= hung_after then
    local old = h.bid
    if not new_block(h) then return fail(h, err or 'probe stopped') end
    if old == h.bid then return fail(h, 'block id reused') end
    return
  end
  local want = (ctl.detail == h.name) and 'd' or 'n'
  h.since_poke = h.since_poke + 1
  if want ~= h.mode then
    if send(h, want .. '\n') then h.mode = want end
  elseif h.since_poke >= keep_every then
    send(h, '\n')
  end
end

local function shutdown()
  for _, h in ipairs(hosts) do release(h) end
  emit({ t = 'bye' })
  rex.stop()
end

emit({ t = 'hello', hosts = names, interval = interval })
for _, h in ipairs(hosts) do emit({ t = 'state', host = h.name, state = 'connecting' }) end

local seq, last_at = 0, os.time()
rex.every(interval, function()
  local now = os.time()
  local grace = now - last_at > 3 * interval
  last_at = now
  load_ctl(grace)
  if ctl.quit or gone then return shutdown() end
  local reconnects = 0
  for _, h in ipairs(hosts) do
    local retry = not h.bid and h.state == 'offline'
    local due = os.time() >= h.next_try
    local lane = not h.slow or seq % 3 == 0
    if due and lane and (not retry or reconnects == 0) then
      if retry then reconnects = reconnects + 1 end
      local started = os.time()
      local ok, err = pcall(tick, h)
      if not ok then fail(h, tostring(err)) end
      h.slow = h.bid ~= nil and os.time() - started >= interval
      local want_lease = h.slow and 3 * lease or lease
      if h.bid and h.lease ~= want_lease then
        if send(h, 'L' .. want_lease .. '\n') then h.lease = want_lease end
      end
    end
    if gone then return shutdown() end
  end
  seq = seq + 1
  emit({ t = 'tick', seq = seq })
  if gone then return shutdown() end
end)
