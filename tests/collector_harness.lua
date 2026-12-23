local root = arg[1] or '.'
local only = arg[2]

local lib = dofile(root .. '/tests/fake_rex_lib.lua')
local encode, decode, new_server = lib.encode, lib.decode, lib.new_server

local function run(opts)
  opts.args.monitor_version = opts.args.monitor_version or '0.3.0'
  local servers = opts.servers
  local clock = 1000
  local events, stopped, tick_fn = {}, false, nil
  local real_time = os.time
  os.time = function() return clock end
  local env_print = print
  print = function(line) events[#events + 1] = decode(line) end
  rex = {
    args = opts.args,
    json = { encode = encode, decode = decode },
    server = function(name)
      local s = servers[name]
      if not s then error('no such host ' .. name) end
      return s
    end,
    servers = function() return {} end,
    sleep = function(sec) clock = clock + sec end,
    stop = function() stopped = true end,
    every = function(_, fn) tick_fn = fn end,
  }
  local chunk = assert(loadfile(root .. '/lua/collector.lua'))
  chunk()
  local iv = tonumber(opts.args.interval) or 2
  for i = 1, opts.ticks do
    if stopped or not tick_fn then break end
    if opts.before_tick then opts.before_tick(i) end
    tick_fn()
    clock = clock + iv
  end
  os.time = real_time
  print = env_print
  return events, stopped
end

local function count(events, pred)
  local n = 0
  for _, e in ipairs(events) do if pred(e) then n = n + 1 end end
  return n
end

local function live(srv, label)
  local n = 0
  for _, s in pairs(srv.sessions) do if s.label == label then n = n + 1 end end
  return n
end

local tmp = os.tmpname()
local function write_ctl(t) local f = io.open(tmp, 'w') f:write(encode(t)) f:close() end

local probe = os.tmpname()
do local f = io.open(probe, 'w') f:write('echo probe') f:close() end

local scenarios = {}

scenarios.frames_and_ticks = function()
  local a, b = new_server(), new_server()
  local ev = run({ servers = { s2 = a, s6 = b }, ticks = 5, args = { hosts = 's2,s6', probe = probe, interval = '2' } })
  assert(ev[1].t == 'hello', 'hello first')
  assert(count(ev, function(e) return e.t == 'tick' end) == 5, 'one tick per round')
  for _, h in ipairs({ 's2', 's6' }) do
    assert(count(ev, function(e) return e.t == 'frame' and e.host == h end) >= 5, 'frames for ' .. h)
    assert(count(ev, function(e) return e.t == 'meta' and e.host == h end) == 1, 'meta once for ' .. h)
  end
  local seqs = {}
  for _, e in ipairs(ev) do
    if e.t == 'frame' and e.host == 's2' then
      local n = tonumber(e.body:match('END (%d+)'))
      assert(not seqs[n], 'no duplicate frame ' .. n)
      seqs[n] = true
    end
  end
  local blk
  for _, s in pairs(a.sessions) do for id, b in pairs(s.blocks) do blk = b end end
  assert(blk.cmd[1] == 'bash' and blk.cmd[5] == '6' and blk.cmd[6] == '2', 'probe gets lease and interval')
  assert(#blk.events >= 4, 'keepalive every tick at default lease')
end

scenarios.recover_missing_cpu_count = function()
  for _, shared in ipairs({false, true}) do
    local a = new_server()
    if shared then a.add_session('rex-monitor', { p = { label = 'rex-monitor-probe', seq = 5 } }) end
    local call, requests, pending = a.call, {}, false
    a.call = function(method, p)
      local result, err = call(method, p)
      if method == 'block.event' and p.event.payload.text == 'i\n' then
        requests[#requests + 1] = os.time()
        pending = true
      elseif method == 'block.method' and p.method == 'format' and pending then
        pending = false
        -- Lose the first responses and reject a zero core count before recovery.
        if #requests >= 4 then
          local cores = #requests == 4 and 0 or 40
          result.content = result.content:gsub('\nM ', '\nI dev-06 linux ' .. cores .. ' bash\nGI 0 gpu 80\nM ')
        end
      end
      return result, err
    end
    local ev = run({ servers = { s6 = a }, ticks = 70, args = { hosts = 's6', probe = probe } })
    assert(#requests == 5, 'expected retries until valid CPU count, got ' .. #requests)
    assert(requests[5] - requests[4] >= 4, 'metadata retries must back off')
    local recovered = 0
    for _, e in ipairs(ev) do
      if e.t == 'frame' then
        if e.body:find('I dev-06 linux 40 ', 1, true) then
          assert(e.body:find('GI 0 gpu 80', 1, true))
          recovered = recovered + 1
        else
          assert(recovered == 0, 'metadata lost after recovery')
        end
      end
    end
    assert(recovered > 10, 'late subscribers need cached metadata')
  end
end

scenarios.down_host_does_not_stop_others = function()
  local ok, bad = new_server(), new_server({ down = true })
  local ev = run({ servers = { s2 = ok, s6 = bad }, ticks = 6, args = { hosts = 's6,s2', probe = probe } })
  assert(count(ev, function(e) return e.t == 'state' and e.host == 's6' and e.state == 'offline' end) >= 1, 's6 offline')
  assert(count(ev, function(e) return e.t == 'frame' and e.host == 's2' end) >= 6, 's2 keeps going')
  assert(count(ev, function(e) return e.t == 'frame' and e.host == 's6' end) == 0, 'no s6 frames')
end

scenarios.pause_destroys_and_resume_recreates = function()
  local a = new_server()
  write_ctl({ nonce = 'x', beat = 0, paused = false })
  local ev = run({ servers = { s2 = a }, ticks = 8, args = { hosts = 's2', probe = probe, ctl = tmp, nonce = 'x' },
    before_tick = function(i)
      write_ctl({ nonce = 'x', beat = i, paused = (i >= 3 and i < 6) })
      if i == 5 then assert(live(a, 'rex-monitor') == 0, 'paused: no session left') end
    end })
  assert(count(ev, function(e) return e.t == 'state' and e.state == 'paused' end) == 1, 'paused once')
  assert(live(a, 'rex-monitor') == 1, 'resumed with one session')
end

scenarios.stale_heartbeat_quits_and_cleans_up = function()
  local a = new_server()
  write_ctl({ nonce = 'x', beat = 7 })
  local ev, stopped = run({ servers = { s2 = a }, ticks = 30, args = { hosts = 's2', probe = probe, ctl = tmp, nonce = 'x' } })
  assert(stopped, 'collector stopped')
  assert(ev[#ev].t == 'bye', 'bye last')
  assert(live(a, 'rex-monitor') == 0, 'own session destroyed')
  local ticks = count(ev, function(e) return e.t == 'tick' end)
  assert(ticks >= 7 and ticks <= 9, 'quit after about 15 s of stale beat, got ' .. ticks)
end

scenarios.wrong_nonce_quits = function()
  local a = new_server()
  write_ctl({ nonce = 'other', beat = 1 })
  local ev, stopped = run({ servers = { s2 = a }, ticks = 3, args = { hosts = 's2', probe = probe, ctl = tmp, nonce = 'x' } })
  assert(stopped and count(ev, function(e) return e.t == 'frame' end) == 0, 'quit before work')
end

scenarios.gc_needs_two_scans_and_spares_others = function()
  local a = new_server()
  local empty = a.add_session('rex-monitor', {})
  local user = a.add_session('sparkling-meadow', {})
  local mixed = a.add_session('rex-monitor', { u1 = { label = 'vim', seq = 3 } })
  local dead = a.add_session('rex-monitor', { p1 = { label = 'rex-monitor-probe', seq = 9, frozen = true } })
  local alive = a.add_session('rex-monitor', { p2 = { label = 'rex-monitor-probe', seq = 0 } })
  local seen_after_first
  run({ servers = { s2 = a }, ticks = 55, args = { hosts = 's2', probe = probe },
    before_tick = function(i) if i == 2 then seen_after_first = a.sessions[empty] ~= nil end end })
  assert(seen_after_first, 'first scan alone must not destroy')
  assert(a.sessions[empty] == nil, 'empty rex-monitor session collected')
  assert(a.sessions[dead] == nil, 'dead probe session collected')
  assert(a.sessions[user] ~= nil, 'user session untouched')
  assert(a.sessions[mixed] ~= nil, 'session with a foreign block untouched')
  assert(a.sessions[alive] ~= nil, 'live probe session untouched')
  assert(live(a, 'rex-monitor') == 2, 'reuse the live probe and spare the mixed session')
end

scenarios.hung_probe_gets_new_block = function()
  local a = new_server({ hung = true })
  run({ servers = { s2 = a }, ticks = 12, args = { hosts = 's2', probe = probe } })
  local n = 0
  for _, s in pairs(a.sessions) do for _ in pairs(s.blocks) do n = n + 1 end end
  assert(n == 1, 'old probe must be removed before replacement')
  local launches = 0
  for _, method in ipairs(a.calls) do if method == 'session.new_block' then launches = launches + 1 end end
  assert(launches == 2, 'expected one replacement')
end

scenarios.detail_mode_sends_d_then_n = function()
  local a = new_server()
  write_ctl({ nonce = 'x', beat = 0 })
  run({ servers = { s2 = a }, ticks = 6, args = { hosts = 's2', probe = probe, ctl = tmp, nonce = 'x' },
    before_tick = function(i) write_ctl({ nonce = 'x', beat = i, detail = (i == 3 or i == 4) and 's2' or nil }) end })
  local evs
  for _, s in pairs(a.sessions) do for _, b in pairs(s.blocks) do evs = table.concat(b.events, '|') end end
  assert(evs:find('d\n', 1, true) and evs:find('n\n', 1, true), 'mode requests sent: ' .. evs)
end

scenarios.shared_probe_survives_pause_and_quit = function()
  local a = new_server()
  local existing = { label = 'rex-monitor-probe', seq = 5, events = {} }
  local sid = a.add_session('rex-monitor', { p = existing, user = { label = 'shell', events = {} } })
  local ev, stopped = run({ servers = { s2 = a }, ticks = 8,
    args = { hosts = 's2,s2', probe = probe, ctl = tmp, nonce = 'x' },
    before_tick = function(i) write_ctl({ nonce = 'x', beat = i, paused = i == 3, quit = i == 7 }) end })
  assert(stopped and a.sessions[sid] and live(a, 'rex-monitor') == 1)
  assert(count(ev, function(e) return e.t == 'frame' and e.block == 'p' end) >= 4)
  assert(#a.sessions[sid].blocks.user.events == 0)
  for _, m in ipairs(a.calls) do
    assert(m ~= 'session.create' and m ~= 'session.destroy' and m ~= 'session.new_block', m)
  end
end

scenarios.shared_probe_owner_exits = function()
  local a = new_server()
  local sid = a.add_session('rex-monitor', { p = { label = 'rex-monitor-probe', seq = 1, events = {} } })
  local ev = run({ servers = { s2 = a }, ticks = 9, args = { hosts = 's2', probe = probe },
    before_tick = function(i) if i == 3 then a.sessions[sid] = nil end end })
  assert(live(a, 'rex-monitor') == 1)
  assert(count(ev, function(e) return e.t == 'frame' and e.block ~= 'p' end) > 0)
end

scenarios.simultaneous_start = function()
  local a = new_server()
  local call = a.call
  a.call = function(method, params)
    if method == 'session.create' then
      a.add_session('rex-monitor', { p = { label = 'rex-monitor-probe', seq = 2, events = {} } })
    end
    return call(method, params)
  end
  local ev = run({ servers = { s2 = a }, ticks = 4, args = { hosts = 's2', probe = probe } })
  assert(live(a, 'rex-monitor') == 1)
  assert(count(ev, function(e) return e.t == 'frame' and e.block == 'p' end) > 0)
  for _, m in ipairs(a.calls) do assert(m ~= 'session.new_block') end
end

scenarios.newer_client_requests_handoff_before_starting = function()
  local a = new_server()
  local old = { label = 'rex-monitor-probe', version = '0.9.0', seq = 5, events = {} }
  local sid = a.add_session('rex-monitor', { old = old })
  local ev = run({ servers = { s2 = a }, ticks = 12,
    args = { hosts = 's2', probe = probe, monitor_version = '0.10.0' },
    before_tick = function(i)
      if i == 3 then
        assert(old.upgrade == '0.10.0' and #old.events == 1, 'one upgrade request')
        assert(a.sessions[sid] and live(a, 'rex-monitor') == 1, 'must wait for the owner')
        a.sessions[sid] = nil
      end
    end })
  assert(live(a, 'rex-monitor') == 1)
  assert(count(ev, function(e) return e.t == 'frame' end) > 0)
  for _, e in ipairs(ev) do
    if e.t == 'frame' then assert(e.body:find('rm=0.10.0 ', 1, true)) end
  end
end

scenarios.owner_retires_on_newer_request = function()
  local a = new_server()
  local ev = run({ servers = { s2 = a }, ticks = 10, args = { hosts = 's2', probe = probe },
    before_tick = function(i)
      if i == 2 then
        for _, session in pairs(a.sessions) do
          for _, b in pairs(session.blocks) do b.upgrade = '0.4.0' end
        end
      end
    end })
  assert(live(a, 'rex-monitor') == 0, 'old owner must not recreate after releasing')
  assert(count(ev, function(e) return e.t == 'upgrade' and e.version == '0.4.0' end) > 0)
end

scenarios.older_client_does_not_downgrade = function()
  local a = new_server()
  local b = { label = 'rex-monitor-probe', version = '1.0.0', seq = 1, events = {} }
  local sid = a.add_session('rex-monitor', { p = b })
  local ev = run({ servers = { s2 = a }, ticks = 5, args = { hosts = 's2', probe = probe } })
  assert(a.sessions[sid] and #b.events == 0 and live(a, 'rex-monitor') == 1)
  assert(count(ev, function(e) return e.t == 'frame' end) == 0)
  assert(count(ev, function(e) return e.t == 'upgrade' and e.version == '1.0.0' end) > 0)
end

scenarios.legacy_probe_is_not_a_version_match = function()
  local a = new_server()
  local b = { label = 'rex-monitor-probe', legacy = true, seq = 1, events = {} }
  local sid = a.add_session('rex-monitor', { p = b, user = {label = 'shell'} })
  local ev = run({ servers = { s2 = a }, ticks = 6, args = { hosts = 's2', probe = probe } })
  assert(a.sessions[sid].blocks.user and #b.events == 0 and live(a, 'rex-monitor') == 1)
  assert(count(ev, function(e) return e.t == 'frame' end) == 0)
  assert(count(ev, function(e) return e.err and e.err:find('legacy probe', 1, true) end) > 0)
end

scenarios.reboot_restores_shell_and_breaks_channel = function()
  local a = new_server()
  local call, broken = a.call, false
  a.call = function(method, params)
    if broken then return nil, 'reading API control: EOF' end
    return call(method, params)
  end
  local opts = { servers = { s2 = a }, ticks = 10, args = { hosts = 's2', probe = probe } }
  local restored, sid
  opts.before_tick = function(i)
    if i == 3 then
      broken = true
      sid = a.order[1]
      restored = { label = 'rex-monitor-probe', argv0 = '-zsh', seq = 33, frozen = true, events = {} }
      a.sessions[sid].blocks = { old = restored, user = { label = 'shell' } }
    end
  end
  local _, stopped = run(opts)
  assert(stopped, 'replace cached control channel')
  broken, opts.before_tick = false, nil
  local ev = run(opts)
  assert(a.sessions[sid].blocks.user and #restored.events == 0)
  assert(count(ev, function(e) return e.t == 'frame' and e.block ~= 'old' end) > 1)
  assert(live(a, 'rex-monitor') == 2, 'one restored session and one live probe')
end

scenarios.restored_login_shell_survives_gc = function()
  local a = new_server()
  local b = { label = 'rex-monitor-probe', argv0 = '-bash', seq = 10, frozen = true, events = {} }
  local id = a.add_session('rex-monitor', { old = b })
  run({ servers = { s2 = a }, ticks = 65, args = { hosts = 's2', probe = probe } })
  assert(a.sessions[id] and #b.events == 0 and live(a, 'rex-monitor') == 2)
end

local failed = 0
local names = {}
for name in pairs(scenarios) do names[#names + 1] = name end
table.sort(names)
for _, name in ipairs(names) do
  if not only or only == name then
    local ok, err = pcall(scenarios[name])
    io.stdout:write((ok and 'ok   ' or 'FAIL ') .. name .. (ok and '' or ('  ' .. tostring(err))) .. '\n')
    if not ok then failed = failed + 1 end
  end
end
os.remove(tmp)
os.remove(probe)
os.exit(failed == 0 and 0 or 1)
