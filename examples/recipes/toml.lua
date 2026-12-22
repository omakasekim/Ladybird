-- recipes.toml: a small TOML subset reader, enough for `ladybird.toml` project files.
--
-- Supported: comments, `key = value` with basic "strings" (\" \\ \n \t escapes), 'literal
-- strings', integers, floats, booleans, single-line arrays of those, inline tables
-- `{ k = v, ... }` (flat), `[table]`, `[a.b]` and `[[array.of.tables]]` headers, bare and
-- quoted keys. Not supported (reported as errors): multi-line strings and arrays, dates.
local T = {}

local function err(line, msg)
  error(("ladybird.toml:%d: %s"):format(line, msg), 0)
end

local function skip_ws(s, i)
  return s:find("[^ \t]", i) or #s + 1
end

local parse_value

local function parse_string(s, i, line)
  local q = s:sub(i, i)
  if s:sub(i, i + 2) == q:rep(3) then err(line, "multi-line strings are not supported") end
  local out, j = {}, i + 1
  while j <= #s do
    local c = s:sub(j, j)
    if c == q then return table.concat(out), j + 1 end
    if c == "\\" and q == '"' then
      local n = s:sub(j + 1, j + 1)
      local map = { n = "\n", t = "\t", r = "\r", ['"'] = '"', ["\\"] = "\\" }
      if not map[n] then err(line, "unsupported escape \\" .. n) end
      out[#out + 1] = map[n]
      j = j + 2
    else
      out[#out + 1] = c
      j = j + 1
    end
  end
  err(line, "unterminated string")
end

local function parse_key(s, i, line)
  i = skip_ws(s, i)
  local c = s:sub(i, i)
  if c == '"' or c == "'" then return parse_string(s, i, line) end
  local k = s:match("^[%w_%-]+", i)
  if not k then err(line, "expected a key") end
  return k, i + #k
end

--- Dotted key path starting at i: returns {parts}, next index.
local function parse_path(s, i, line)
  local parts = {}
  while true do
    local k
    k, i = parse_key(s, i, line)
    parts[#parts + 1] = k
    i = skip_ws(s, i)
    if s:sub(i, i) ~= "." then return parts, i end
    i = i + 1
  end
end

function parse_value(s, i, line)
  i = skip_ws(s, i)
  local c = s:sub(i, i)
  if c == '"' or c == "'" then return parse_string(s, i, line) end
  if c == "[" then
    local arr = {}
    i = i + 1
    while true do
      i = skip_ws(s, i)
      if s:sub(i, i) == "]" then return arr, i + 1 end
      if i > #s then err(line, "arrays must be on one line") end
      local v
      v, i = parse_value(s, i, line)
      arr[#arr + 1] = v
      i = skip_ws(s, i)
      local d = s:sub(i, i)
      if d == "," then
        i = i + 1
      elseif d ~= "]" then
        err(line, "expected , or ] in array")
      end
    end
  end
  if c == "{" then
    local t = {}
    i = i + 1
    while true do
      i = skip_ws(s, i)
      if s:sub(i, i) == "}" then return t, i + 1 end
      local k
      k, i = parse_key(s, i, line)
      i = skip_ws(s, i)
      if s:sub(i, i) ~= "=" then err(line, "expected = in inline table") end
      t[k], i = parse_value(s, i + 1, line)
      i = skip_ws(s, i)
      local d = s:sub(i, i)
      if d == "," then
        i = i + 1
      elseif d ~= "}" then
        err(line, "expected , or } in inline table")
      end
    end
  end
  local word = s:match("^[%w_%+%-%.:]+", i)
  if not word then err(line, "expected a value") end
  if word == "true" then return true, i + 4 end
  if word == "false" then return false, i + 5 end
  local num = tonumber((word:gsub("_", "")))
  if num == nil then err(line, "unsupported value '" .. word .. "' (quote strings)") end
  return num, i + #word
end

local function descend(root, parts, line)
  local t = root
  for _, k in ipairs(parts) do
    if t[k] == nil then t[k] = {} end
    t = t[k]
    if type(t) ~= "table" then err(line, "key '" .. k .. "' is not a table") end
    -- An array of tables: continue in its last element.
    if t[1] ~= nil and type(t[#t]) == "table" then t = t[#t] end
  end
  return t
end

--- Parse TOML text into a Lua table. Raises "ladybird.toml:<line>: message" on errors.
function T.decode(src)
  local root, cur = {}, nil
  cur = root
  local line = 0
  for raw in (src .. "\n"):gmatch("(.-)\r?\n") do
    line = line + 1
    local s = raw
    local i = skip_ws(s, 1)
    local c = s:sub(i, i)
    if i > #s or c == "#" then
      -- blank or comment
    elseif s:sub(i, i + 1) == "[[" then
      local parts, j = parse_path(s, i + 2, line)
      if s:sub(j, j + 1) ~= "]]" then err(line, "expected ]]") end
      local last = table.remove(parts)
      local parent = descend(root, parts, line)
      parent[last] = parent[last] or {}
      local arr = parent[last]
      if type(arr) ~= "table" then err(line, "'" .. last .. "' is not an array") end
      local t = {}
      arr[#arr + 1] = t
      cur = t
    elseif c == "[" then
      local parts, j = parse_path(s, i + 1, line)
      if s:sub(j, j) ~= "]" then err(line, "expected ]") end
      cur = descend(root, parts, line)
    else
      local parts, j = parse_path(s, i, line)
      j = skip_ws(s, j)
      if s:sub(j, j) ~= "=" then err(line, "expected =") end
      local v
      v, j = parse_value(s, j + 1, line)
      j = skip_ws(s, j)
      if j <= #s and s:sub(j, j) ~= "#" then err(line, "unexpected text after value") end
      local last = table.remove(parts)
      local t = cur
      for _, k in ipairs(parts) do
        t[k] = t[k] or {}
        t = t[k]
      end
      t[last] = v
    end
  end
  return root
end

return T
