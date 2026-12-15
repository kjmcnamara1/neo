-- Colour swatches: `#rgb`/`#rrggbb`/`#rrggbbaa`, `rgb()`/`rgba()` and
-- `hsl()`/`hsla()` literals get an inline `■` extmark tinted with the
-- colour (one `ColorSwatch<RRGGBB>` highlight group per colour). Toggle
-- with `\ H` (see `neo.visual`); alpha is dropped.

local M = {}

M.enabled = true

local minted = {}

local function mint(hex)
  if not minted[hex] then
    minted[hex] = true
    neo.api.set_hl(0, "ColorSwatch" .. hex, { fg = "#" .. hex })
  end
  return "ColorSwatch" .. hex
end

local function hex6(r, g, b)
  return string.format("%02X%02X%02X", r, g, b)
end

local function expand(h)
  if #h == 3 or #h == 4 then
    return (h:sub(1, 3):gsub(".", function(c)
      return c .. c
    end)):upper()
  end
  return h:sub(1, 6):upper()
end

local function hsl(h, s, l)
  h = (h % 360) / 360
  s = math.min(100, s) / 100
  l = math.min(100, l) / 100
  if s == 0 then
    local v = math.floor(l * 255 + 0.5)
    return hex6(v, v, v)
  end
  local q = l < 0.5 and l * (1 + s) or l + s - l * s
  local p = 2 * l - q
  local function chan(t)
    if t < 0 then
      t = t + 1
    end
    if t > 1 then
      t = t - 1
    end
    if t < 1 / 6 then
      return p + (q - p) * 6 * t
    end
    if t < 1 / 2 then
      return q
    end
    if t < 2 / 3 then
      return p + (q - p) * (2 / 3 - t) * 6
    end
    return p
  end
  return hex6(
    math.floor(chan(h + 1 / 3) * 255 + 0.5),
    math.floor(chan(h) * 255 + 0.5),
    math.floor(chan(h - 1 / 3) * 255 + 0.5)
  )
end

function M.find(lines)
  local out = {}
  local seen = {}
  local function add(row, col, hex)
    local key = row .. ":" .. col
    if not seen[key] then
      seen[key] = true
      out[#out + 1] = { row = row, col = col, hex = hex }
    end
  end
  for i, line in ipairs(lines) do
    local row = i - 1
    for _, pat in ipairs({ "#(%x%x%x%x%x%x%x%x)", "#(%x%x%x%x%x%x)", "#(%x%x%x%x)", "#(%x%x%x)" }) do
      local pos = 1
      while pos <= #line do
        local s, e, h = line:find(pat, pos)
        if not s then
          break
        end
        add(row, s - 1, expand(h))
        pos = e + 1
      end
    end
    local pos = 1
    while pos <= #line do
      local s, e, r, g, b = line:find("rgba?%((%d+)%s*,%s*(%d+)%s*,%s*(%d+)", pos)
      if not s then
        break
      end
      add(row, s - 1, hex6(math.min(255, tonumber(r)), math.min(255, tonumber(g)), math.min(255, tonumber(b))))
      pos = e + 1
    end
    pos = 1
    while pos <= #line do
      local s, e, h, sat, lig = line:find("hsla?%((%d+)%s*,%s*(%d+)%%%s*,%s*(%d+)%%", pos)
      if not s then
        break
      end
      add(row, s - 1, hsl(tonumber(h), tonumber(sat), tonumber(lig)))
      pos = e + 1
    end
  end
  table.sort(out, function(a, b)
    return a.row < b.row or (a.row == b.row and a.col < b.col)
  end)
  return out
end

function M.scan(buf)
  buf = buf or 0
  if not M.enabled then
    return
  end
  if buf ~= 0 and not neo.buf.valid(buf) then
    return
  end
  local ns = neo.api.create_namespace("colors")
  neo.buf.clear_namespace(buf, ns)
  for _, m in ipairs(M.find(neo.buf.lines(buf))) do
    neo.buf.set_extmark(buf, ns, m.row, m.col, {
      end_row = m.row,
      end_col = m.col,
      virt_text = { { "■ ", mint(m.hex) } },
      virt_text_pos = "inline",
      priority = 4096,
    })
  end
end

function M.toggle()
  M.enabled = not M.enabled
  local ok, bufs = pcall(neo.buffers)
  if not ok then
    return
  end
  if M.enabled then
    for _, b in ipairs(bufs) do
      M.scan(b.id)
    end
  else
    local ns = neo.api.create_namespace("colors")
    for _, b in ipairs(bufs) do
      neo.buf.clear_namespace(b.id, ns)
    end
  end
end

function M.setup(opts)
  if type(opts) == "table" and opts.enabled ~= nil then
    M.enabled = not not opts.enabled
  end
end

function M.setup_plugin()
  neo.on("BufOpen", function(ev)
    M.scan(ev.buf)
  end)
  neo.on("TextChanged", function(ev)
    M.scan(ev.buf)
  end)
end

return M
