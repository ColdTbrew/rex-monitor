local function encode(v)
  local t = type(v)
  if t == 'nil' then return 'null' end
  if t == 'boolean' or t == 'number' then return tostring(v) end
  if t == 'string' then
    return '"' .. v:gsub('[%c"\\]', function(c) return string.format('\\u%04x', c:byte()) end) .. '"'
  end
  if #v > 0 then
    local parts = {}
    for i, x in ipairs(v) do parts[i] = encode(x) end
    return '[' .. table.concat(parts, ',') .. ']'
  end
  local parts = {}
  for k, x in pairs(v) do parts[#parts + 1] = encode(tostring(k)) .. ':' .. encode(x) end
  table.sort(parts)
  return '{' .. table.concat(parts, ',') .. '}'
end

local function decode(s)
  local lua = s:gsub('"([%w_]+)":', '%1='):gsub('%[', '{'):gsub('%]', '}'):gsub('null', 'nil')
  return assert(loadstring('return ' .. lua))()
end

local PROFILES = {
  s15 = { ncpu = 56, mem = 264031232, cpu = 86, memp = 47, load = 1.3, rx = 2.1e6, tx = 0.8e6, kern = '5.15.0-198-generic', host = 'dev15',
          gpus = { 'NVIDIA_TITAN_Xp', 12288, { 97, 94, 91, 88 } }, oom = 2, shm = { 132015616, 0.41 },
          jobs = { { 'alice', 'train.py --cfg vit_l.yaml', { 0, 1, 2, 3 }, 10900 } }, disks = { { '/', 853155300, 0.81 }, { '/data', 7814026584, 0.64 } } },
  s2 = { ncpu = 48, mem = 131432296, cpu = 41, memp = 78, load = 0.35, rx = 14.2e6, tx = 3.1e6, kern = '5.15.0-198-generic', host = 'dev02',
         gpus = { 'NVIDIA_A100_80GB_PCIe', 81920, { 31 } }, oom = 0, shm = { 65716148, 0.03 },
         jobs = { { 'bob', '-m llama_recipes.finetuning --lr 2e-5', { 0 }, 57000 } }, disks = { { '/', 853155300, 0.68 }, { '/data', 2305645836, 0.84 } } },
  s6 = { ncpu = 64, mem = 131432296, cpu = 12, memp = 24, load = 0.12, rx = 0.5e6, tx = 0.2e6, kern = '6.8.0-49-generic', host = 'dev06',
         disks = { { '/', 468346880, 0.52 } } },
}

function profile_renderer(name)
  local p = PROFILES[name] or PROFILES.s6
  local seed = 0
  for i = 1, #name do seed = seed * 31 + name:byte(i) end
  local rnd = seed % 2147483647
  local function noise()
    rnd = (rnd * 16807) % 2147483647
    return rnd / 2147483647 - 0.5
  end
  local busy, idle, rx, tx, up = 1e8, 4e8, 5e12, 4e12, 4514616
  local cores = {}
  for c = 1, p.ncpu do cores[c] = { 1e6, 4e6 } end
  return function(b, q)
    local dt = 2
    local pct = math.max(1, math.min(99, p.cpu + 14 * noise() + 6 * math.sin(q / 4)))
    local jiffies = 100 * dt * p.ncpu
    busy = busy + math.floor(jiffies * pct / 100)
    idle = idle + math.floor(jiffies * (100 - pct) / 100)
    rx = rx + math.floor(dt * p.rx * (1 + noise()))
    tx = tx + math.floor(dt * p.tx * (1 + noise()))
    up = up + dt
    local l = {}
    local function add(x) l[#l + 1] = x end
    add(string.format('N %d %s', q, b.drill and 'd' or ''))
    add(string.format('C %d 0 %d %d 0 0 0 0', math.floor(busy * 0.8), math.floor(busy * 0.2), idle))
    if b.drill then
      local k, kn = 'K', 0
      for c = 1, p.ncpu do
        local cp = math.max(0, math.min(100, pct + 40 * noise()))
        cores[c][1] = cores[c][1] + 200
        cores[c][2] = cores[c][2] + math.floor(200 * (100 - cp) / 100)
        k = k .. string.format(' %d %d %d', c - 1, cores[c][1], cores[c][2])
        kn = kn + 1
        if kn == 3 then add(k) k, kn = 'K', 0 end
      end
      if kn > 0 then add(k) end
    end
    if q == 0 then
      add(string.format('I %s %s %d 5.1.16', p.host, p.kern, p.ncpu))
      for i, u in ipairs((p.gpus or { nil, nil, {} })[3]) do add(string.format('GI %d %s %d', i - 1, p.gpus[1], p.gpus[2])) end
    end
    local avail = math.floor(p.mem * (1 - (p.memp + 3 * noise()) / 100))
    add(string.format('M %d %d 67108860 54697172 1024000 %d', p.mem, avail, math.floor(p.mem * 0.2)))
    local l1 = p.load * p.ncpu * (1 + 0.1 * noise())
    add(string.format('L %.2f %.2f %.2f 17/2301', l1, l1 * 0.95, l1 * 0.9))
    add(string.format('U %d.00', up))
    add(string.format('NET eno1 %d %d', rx, tx))
    if q % 15 == 0 or b.drill then
      for _, d in ipairs(p.disks) do add(string.format('D %s %d %d', d[1], d[2], math.floor(d[2] * d[3]))) end
      if p.shm then add(string.format('SHM %d %d', p.shm[1], math.floor(p.shm[1] * p.shm[2]))) end
      if p.gpus then
        add('GP -')
        for ji, j in ipairs(p.jobs or {}) do
          for _, g in ipairs(j[3]) do add(string.format('GP %d %d %d %s %s', g, 4000 + ji * 100 + g, j[4], j[1], j[2])) end
        end
      end
    end
    add('OOM ' .. (p.oom or 0))
    if p.gpus then
      for i, u in ipairs(p.gpus[3]) do
        local util = math.max(0, math.min(100, math.floor(u + 8 * noise())))
        local temp = 60 + math.floor(util / 4)
        local thr = (i == 1 and util > 90) and '0x0004' or '0x0000'
        add(string.format('G %d,%d,%d,%d,%d,%.2f,%d,250.00,%d,1911,%s,%d 1', i - 1, util, math.floor(p.gpus[2] * 0.9), p.gpus[2], temp, 150 + util,
          math.floor(util * 0.6), 1100 + util * 7, thr, 30 + math.floor(util / 2)))
      end
    end
    if b.drill then
      local procs = { { 'alice', 'python train.py --cfg big' }, { 'bob', 'torchrun --nproc 4 ft.py' }, { 'root', 'rex server' }, { 'carol', 'jupyter-lab' } }
      for i, pr in ipairs(procs) do
        add(string.format('P %d %s %.1f %.1f %d %s', 1000 + i * 37, pr[1], 400 / i + 10 * noise(), 8 / i, 4096000 / i, pr[2]))
      end
    end
    add('END ' .. q)
    return table.concat(l, '\n')
  end
end

local function new_server(opts)
  local srv = { sessions = {}, order = {}, next_id = 0, calls = {}, opts = opts or {} }
  function srv.add_session(label, blocks)
    srv.next_id = srv.next_id + 1
    local id = 'pre' .. srv.next_id
    srv.sessions[id] = { label = label, blocks = blocks or {} }
    srv.order[#srv.order + 1] = id
    return id
  end
  srv.call = function(method, p)
    srv.calls[#srv.calls + 1] = method
    if srv.opts.down then return nil, 'unreachable' end
    if method == 'server.version' then return { rex_version = '1.0.2-preview.2', api_revision = 37 } end
    if method == 'session.list' then
      local out = {}
      for _, id in ipairs(srv.order) do
        local s = srv.sessions[id]
        if s then out[#out + 1] = { session_id = id, label = s.label } end
      end
      return { sessions = out }
    end
    if method == 'session.create' then
      srv.next_id = srv.next_id + 1
      local id = 's' .. srv.next_id
      srv.sessions[id] = { label = p.label, blocks = {} }
      srv.order[#srv.order + 1] = id
      return { session_id = id }
    end
    local s = p.session_id and srv.sessions[p.session_id]
    if not s then return nil, '404 not found: session' end
    if method == 'session.attach' then return {} end
    if method == 'session.destroy' then srv.sessions[p.session_id] = nil return {} end
    if method == 'session.list_blocks' then
      local out = {}
      for id, b in pairs(s.blocks) do out[#out + 1] = { block_id = id, label = b.label } end
      return { blocks = out }
    end
    if method == 'session.new_block' then
      srv.next_id = srv.next_id + 1
      local id = 'b' .. srv.next_id
      s.blocks[id] = { label = p.label, seq = -1, version = p.options.command[7], cmd = p.options.command, events = {} }
      return { block_id = id }
    end
    local b = s.blocks[p.block_id]
    if not b then return nil, '404 not found: block' end
    if method == 'block.event' then
      local text = p.event.payload.text
      b.events = b.events or {}
      b.events[#b.events + 1] = text
      if text:match('^upgrade=') then b.upgrade = text:match('^upgrade=(%S+)') end
      if text:match('^d') then b.drill = true elseif text:match('^n') then b.drill = false end
      return {}
    end
    if method == 'block.method' then
      if p.method == 'process' then return { child = { argv0 = b.argv0 or 'bash' } } end
      if not (srv.opts.hung and b.seq >= 0) and not b.frozen then b.seq = b.seq + 1 end
      local q = b.seq
      local header = b.legacy and '' or ('rm=' .. (b.version or '0.3.0') .. ' upgrade=' .. (b.upgrade or '-') .. ' ')
      if srv.opts.profile then return { content = srv.render(b, q):gsub('^(N %d+ )', '%1' .. header) } end
      return { content = string.format('N %d %s\nC %d 0 0 %d\nM 1000 400 0 0 0 0\nL 0.5 0.4 0.3 1/100\nU %d.00\nNET eth0 %d %d\nEND %d', q, header, 100 * q + 100, 300 * q + 300, 1000 + 2 * q, 5000 * q, 1000 * q, q) }
    end
    return nil, 'unknown method ' .. method
  end
  if srv.opts.profile then srv.render = profile_renderer(srv.opts.profile) end
  return srv
end

return { encode = encode, decode = decode, new_server = new_server }
