local args = rex.args or {}
local LABEL, PROBE_LABEL = 'rex-monitor', 'rex-monitor-probe'
local VERSION = args.monitor_version
local function components(v)
  return string.match(v or '', '^(%d+)%.(%d+)%.(%d+)$')
end
assert(components(VERSION), 'missing rex-monitor version')

local function newer(a, b)
  local x, y = {components(a)}, {components(b)}
  for i = 1, 3 do
    if tonumber(x[i]) ~= tonumber(y[i]) then return tonumber(x[i]) > tonumber(y[i]) end
  end
  return false
end

local interval = tonumber(args.interval) or 2
local lease = math.max(6, 3 * interval)
local keep_every = math.max(1, math.floor(lease / (2 * interval)))
local hung_after = math.ceil(2 * lease / interval) + 1
local beat_limit = math.ceil(math.max(15, 4 * interval) / interval)
local GC_EVERY = 30
local json = rex.json

local out
if args.events == 'stdout' then
  out = io.stdout
elseif args.events and args.events ~= '' then
  out = io.open(args.events, 'w')
end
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

local hosts, seen_names = {}, {}
for _, name in ipairs(names) do
  if not seen_names[name] then
    seen_names[name] = true
    hosts[#hosts + 1] = {
      name = name, state = 'connecting', fails = 0, next_try = 0, seq = -1, still = 0,
      since_poke = 0, mode = 'n', created = {}, gc_prev = {}, gc_at = 0, rev = nil,
    }
  end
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

local function list_of(r, key)
  if type(r) ~= 'table' then return nil end
  if type(r[key]) == 'table' then return r[key] end
  if r[1] ~= nil then return r end
  return {}
end

local function probe_block(b)
  return b.label == PROBE_LABEL and (not b.placement or b.placement == 'detached')
    and (not b.flavor or b.flavor == 'com.superlogical.terminal.shell')
end

-- Rex can restore a detached probe as a login shell after reboot. Its label
-- and screen may survive, but our bash -c process never has a login argv0.
local function restored_shell(h, sid, bid)
  local p = raw_call(h, 'block.method', {
    session_id = sid, block_id = bid, method = 'process', args = {},
  })
  local child = p and p.child
  return child and type(child.argv0) == 'string' and child.argv0:sub(1, 1) == '-'
end

local function release(h)
  if h.sid and h.created[h.sid] then
    local blocks = list_of(call(h, 'session.list_blocks', { session_id = h.sid }), 'blocks')
    if blocks and (#blocks == 0 or (#blocks == 1 and probe_block(blocks[1])
        and (blocks[1].block_id or blocks[1].id) == h.bid
        and not restored_shell(h, h.sid, h.bid))) then
      raw_call(h, 'session.destroy', { session_id = h.sid })
    end
    h.created[h.sid] = nil
  elseif h.bid and h.mode == 'd' and not restored_shell(h, h.sid, h.bid) then
    call(h, 'block.event', { session_id = h.sid, block_id = h.bid,
      event = { type = 'paste', payload = { text = 'n\n' } } })
  end
  h.info, h.info_delay, h.info_due = nil, nil, nil
  h.sid, h.bid, h.seq, h.mode, h.still = nil, nil, -1, 'n', 0
end

local restart = false
local function fail(h, err)
  -- rex.server(name) is cached for the life of rex do. Let the Rust
  -- supervisor replace that process once a previously live channel breaks.
  if h.was_online and tostring(err):find('reading API control', 1, true) then
    h.broken = (h.broken or 0) + 1
    if h.broken >= 2 then restart = true end
  else
    h.broken = 0
  end
  h.fails = h.fails + 1
  release(h)
  h.srv = nil
  local delay = math.min(60, 2 ^ math.min(h.fails, 6))
  h.next_try = os.time() + delay + math.random() * delay * 0.2
  set_state(h, 'offline', err)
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
    if not probe_block(b) then return nil end
    local bid = b.block_id or b.id
    if bid and restored_shell(h, sid, bid) then return nil end
    local r = bid and read_block(h, sid, bid)
    if not r or not last_seq(r.content) then return nil end
    parts[#parts + 1] = tostring(bid) .. '=' .. tostring(last_seq(r.content))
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
        -- An owner may legitimately sample only once per minute.
        local stale_after = fp == 'empty' and GC_EVERY or 90
        if prev and prev.fp == fp and now - prev.at >= stale_after then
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
    options = { shell = 'none', command = { 'bash', '-c', PROBE, 'rexmon', tostring(lease), tostring(interval), VERSION } },
  })
  if not b or not b.block_id then return nil, err end
  h.bid, h.seq, h.still, h.mode, h.since_poke, h.lease = b.block_id, -1, 0, 'n', 0, lease
  return true
end

-- Never send a frame from another release to this CLI. Only the owner
-- retires a live probe. A requester waits for its reservation to disappear.
local function compatible(h, body, sid, bid)
  local remote, requested = body:match('^%s*N %d+ rm=(%S+) upgrade=(%S+)')
  if not components(remote) then return nil, 'legacy probe: update and close old CLI' end
  local newest = remote
  if components(requested) and newer(requested, newest) then newest = requested end
  if newer(newest, VERSION) then
    h.required = newest
    emit({ t = 'upgrade', version = newest })
    return nil, 'update CLI to v' .. newest
  end
  if remote ~= VERSION then
    if requested ~= VERSION and not h.created[sid] then
      raw_call(h, 'block.event', { session_id = sid, block_id = bid,
        event = { type = 'paste', payload = { text = 'upgrade=' .. VERSION .. '\n' } } })
    end
    return nil, 'waiting for probe v' .. VERSION
  end
  return true
end

-- A one-shot response can be overwritten before either the owner or a
-- subscriber reads it. Retry on fresh frames, at most every 30s after backoff.
local function request_info(h)
  local now = os.time()
  if h.info_due and now < h.info_due then return end
  h.info_delay = math.min(30, (h.info_delay or 1) * 2)
  h.info_due = now + h.info_delay
  send(h, 'i\n')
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
  local matched, why = compatible(h, body, h.sid, h.bid)
  if not matched then return nil, why end
  if seq < h.seq then return nil, 'frame number went back' end
  -- A late local subscriber needs the one-shot I/GI records as well.
  local cores = tonumber(body:match('\nI %S+ %S+ (%d+)%s'))
  if cores and cores > 0 then
    local info = {}
    for line in body:gmatch('[^\r\n]+') do
      if line:match('^G?I ') then info[#info + 1] = line end
    end
    h.info = table.concat(info, '\n')
  elseif h.info then
    body = body:gsub('\nEND ', function() return '\n' .. h.info .. '\nEND ' end, 1)
  else
    request_info(h)
  end
  h.was_online, h.broken = true, 0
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

-- A session is also a reservation. Recheck after creating one so simultaneous
-- starters agree on the oldest Rex session before either starts a probe.
local function subscribe(h)
  local sessions, err = raw_call(h, 'session.list', {})
  local list = list_of(sessions, 'sessions')
  if not list then return nil, err or 'session list unavailable' end
  local ids = {}
  for _, s in ipairs(list) do
    local id = s.session_id or s.id
    if s.label == LABEL and id and (not h.sid or id < h.sid) then ids[#ids + 1] = id end
  end
  table.sort(ids)
  local pending = false
  for _, id in ipairs(ids) do
    local attached = raw_call(h, 'session.attach', { session_id = id })
    local blocks = attached and list_of(raw_call(h, 'session.list_blocks', { session_id = id }), 'blocks')
    if not blocks or #blocks == 0 then
      pending = true
    else
      for _, b in ipairs(blocks) do
        local bid = b.block_id or b.id
        if probe_block(b) and not (bid and restored_shell(h, id, bid)) then
          pending = true
          local r = bid and read_block(h, id, bid)
          local body = r and r.content or ''
          local seq = last_seq(body)
          if seq and body:match('^%s*N (%d+)') == tostring(seq) and body:find('\nC ', 1, true)
              and body:find('\nM ', 1, true) then
            local matched, why = compatible(h, body, id, bid)
            if not matched then return nil, why end
            release(h)
            h.sid, h.bid, h.lease = id, bid, lease
            meta(h)
            -- Ask for the one-shot host/GPU metadata without changing the owner's cadence.
            request_info(h)
            pcall(rex.sleep, 0.3)
            return read_frame(h)
          end
        end
      end
    end
  end
  if pending then return nil, 'waiting for existing probe' end
  return false
end

local function setup(h)
  if h.required then
    emit({ t = 'upgrade', version = h.required })
    return fail(h, 'update CLI to v' .. h.required)
  end
  if not h.srv then
    local ok, srv = pcall(rex.server, h.name)
    if not ok or not srv then return fail(h, 'unknown host: ' .. tostring(srv)) end
    h.srv = srv
  end
  set_state(h, 'connecting')
  if os.time() >= h.gc_at then gc(h) end
  local joined, why = subscribe(h)
  if joined then return end
  if joined == nil then return fail(h, why) end
  if not h.sid then
    local s, err = raw_call(h, 'session.create', { label = LABEL })
    if not s or not s.session_id then return fail(h, err) end
    h.sid = s.session_id
    h.created[h.sid] = true
    joined, why = subscribe(h)
    if joined then return end
    if joined == nil then return fail(h, why) end
    local ok, aerr = raw_call(h, 'session.attach', { session_id = h.sid })
    if not ok then return fail(h, aerr) end
  end
  meta(h)
  local ok, err = new_block(h)
  if not ok then return fail(h, err) end
  pcall(rex.sleep, 0.3)
  local received, reason = read_frame(h)
  if not received then return fail(h, reason) end
  pcall(rex.sleep, 1.0)
  received, reason = read_frame(h)
  if not received then return fail(h, reason) end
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
  local limit = h.created[h.sid] and hung_after or math.max(hung_after, math.ceil(65 / interval))
  if not ok or h.still >= limit then
    -- Never add a second block beside a stalled or borrowed one.
    return fail(h, err or 'probe stopped')
  end
  local want = (ctl.detail == h.name) and 'd' or 'n'
  h.since_poke = h.since_poke + 1
  if want ~= h.mode then
    if send(h, want .. '\n') then h.mode = want end
  elseif h.created[h.sid] and h.since_poke >= keep_every then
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
      if h.bid and h.created[h.sid] and h.lease ~= want_lease then
        if send(h, 'L' .. want_lease .. '\n') then h.lease = want_lease end
      end
    end
    if gone or restart then return shutdown() end
  end
  seq = seq + 1
  emit({ t = 'tick', seq = seq })
  if gone then return shutdown() end
end)
