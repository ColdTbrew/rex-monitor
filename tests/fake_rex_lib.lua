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
      s.blocks[id] = { label = p.label, seq = -1, cmd = p.options.command, events = {} }
      return { block_id = id }
    end
    local b = s.blocks[p.block_id]
    if not b then return nil, '404 not found: block' end
    if method == 'block.event' then b.events[#b.events + 1] = p.event.payload.text return {} end
    if method == 'block.method' then
      if not (srv.opts.hung and b.seq >= 0) and not b.frozen then b.seq = b.seq + 1 end
      local q = b.seq
      return { content = string.format('N %d \nC %d 0 0 %d\nM 1000 400 0 0 0 0\nL 0.5 0.4 0.3 1/100\nU %d.00\nNET eth0 %d %d\nEND %d', q, 100 * q + 100, 300 * q + 300, 1000 + 2 * q, 5000 * q, 1000 * q, q) }
    end
    return nil, 'unknown method ' .. method
  end
  return srv
end

return { encode = encode, decode = decode, new_server = new_server }
