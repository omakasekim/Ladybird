-- recipes.util: small helpers shared by the recipes. Only the `ladybird` API and the Lua
-- standard library are used, so every recipe also runs under a test host.
local lb = ladybird
local U = {}

--- Quote a string for POSIX shells: 'it''s' style.
function U.q(s)
  s = tostring(s)
  if s ~= "" and not s:find("[^%w%-%._/:=@%%+,]") then return s end
  return "'" .. s:gsub("'", "'\\''") .. "'"
end

--- Wrap text in bracketed-paste markers so a multi-line message reaches an agent's prompt as
--- one paste instead of one submit per line.
function U.paste(text)
  return "\27[200~" .. text .. "\27[201~"
end

function U.exists(path)
  local f = io.open(path, "r")
  if f then f:close() return true end
  return false
end

function U.join(a, b)
  if b:sub(1, 1) == "/" then return b end
  if a:sub(-1) == "/" then return a .. b end
  return a .. "/" .. b
end

function U.dirname(p)
  local d = p:match("^(.*)/[^/]*$")
  if d == nil or d == "" then return "/" end
  return d
end

function U.basename(p)
  return p:match("([^/]+)/*$") or p
end

--- The nearest directory at or above `dir` that holds `.git` (a dir or a worktree file).
function U.repo_root(dir)
  local d = dir
  for _ = 1, 64 do
    if U.exists(U.join(d, ".git")) or U.exists(U.join(d, ".git/HEAD")) then return d end
    if d == "/" or d == "" then return nil end
    d = U.dirname(d)
  end
  return nil
end

--- The pane id inside a `run` / `pane.split` / `tab.create` result.
function U.id(r)
  if type(r) ~= "table" then return nil end
  local p = r.pane
  if type(p) == "table" then return p.id end
  return p
end

--- All pane ids in a layout node, left to right / top to bottom.
function U.layout_panes(node, out)
  out = out or {}
  if type(node) ~= "table" then return out end
  if node.pane then
    out[#out + 1] = node.pane
  elseif node.children then
    for _, c in ipairs(node.children) do U.layout_panes(c, out) end
  end
  return out
end

--- (tab, session) holding pane `id` in a `state.get` result.
function U.tab_of(st, id)
  for _, s in ipairs(st.sessions or {}) do
    for _, t in ipairs(s.tabs or {}) do
      for _, p in ipairs(U.layout_panes(t.layout)) do
        if p == id then return t, s end
      end
    end
  end
  return nil
end

--- The active tab of the active (or first) session.
function U.active_tab(st)
  local s = (st.sessions or {})[1]
  for _, x in ipairs(st.sessions or {}) do
    if x.id == st.active_session then s = x end
  end
  if not s then return nil end
  for _, t in ipairs(s.tabs or {}) do
    if t.id == s.active_tab then return t, s end
  end
  return (s.tabs or {})[1], s
end

--- Pane id for a label (or nil).
function U.find_label(st, label)
  for id, p in pairs(st.panes or {}) do
    if p.label == label then return id end
  end
  return nil
end

--- `base`, or `base-2`, `base-3`, ... whichever is free (labels are unique per server).
function U.unique_label(st, base, taken)
  taken = taken or {}
  local used = {}
  for _, p in pairs(st.panes or {}) do
    if p.label then used[p.label] = true end
  end
  local name, n = base, 1
  while used[name] or taken[name] do
    n = n + 1
    name = base .. "-" .. n
  end
  taken[name] = true
  return name
end

--- The pane an action was started from, else the active pane.
function U.ctx_pane(ctx, st)
  if ctx and ctx.pane then return ctx.pane end
  local t = U.active_tab(st or lb.state())
  return t and (t.active_pane or U.layout_panes(t.layout)[1]) or nil
end

--- Number of panes per column for `n` panes in a `layout` ("grid", "columns" or "rows").
function U.shape(n, layout)
  local cols
  if layout == "columns" then
    cols = n
  elseif layout == "rows" then
    cols = 1
  else
    cols = math.ceil(math.sqrt(n))
  end
  local per = {}
  for c = 1, cols do per[c] = 0 end
  for i = 1, n do
    local c = (i - 1) % cols + 1
    per[c] = per[c] + 1
  end
  return per
end

local function split(target, dir, ratio, item)
  return U.id(lb.call("pane.split", {
    target = target, direction = dir, ratio = ratio,
    command = item.command, label = item.label, cwd = item.cwd, env = item.env,
  }))
end

--- Lay out `items` ({command?, label?, cwd?, env?} each) as equal tiles.
--- opts: first = existing pane to reuse for item 1 (its command is typed into it),
---       title = tab title, session = session id/name, layout = "grid"|"columns"|"rows".
--- Returns the pane ids in item order.
function U.tile(items, opts)
  opts = opts or {}
  local n = #items
  if n == 0 then return {} end
  local ids = {}
  local first = items[1]
  if opts.first then
    ids[1] = opts.first
    if first.label then lb.call("pane.label", { target = opts.first, label = first.label }) end
    if first.command then
      local cmd = first.command
      if type(cmd) == "table" then
        local words = {}
        for i, w in ipairs(cmd) do words[i] = U.q(w) end
        cmd = table.concat(words, " ")
      end
      if first.cwd then cmd = "cd " .. U.q(first.cwd) .. " && " .. cmd end
      lb.send(opts.first, cmd .. "\r")
    end
  elseif first.env and first.command then
    -- tab.create takes no env; `run` does (new tab, titled by the label until renamed below).
    ids[1] = U.id(lb.run {
      command = first.command, label = first.label, cwd = first.cwd, env = first.env,
      session = opts.session, split = "tab",
    })
  else
    local ok, r = pcall(lb.call, "tab.create", {
      session = opts.session, title = opts.title, cwd = first.cwd, command = first.command,
    })
    if not ok then
      -- No session yet: start one.
      r = lb.call("session.create", { name = opts.title, cwd = first.cwd, command = first.command })
    end
    ids[1] = U.id(r)
    if first.label then lb.call("pane.label", { target = ids[1], label = first.label }) end
  end
  local tab = U.tab_of(lb.state(), ids[1])
  if opts.title and tab and tab.title ~= opts.title then
    lb.call("tab.rename", { tab = tab.id, title = opts.title })
  end

  -- Column tops come from item order: item i lands in column (i-1) % cols + 1, row by row.
  local per = U.shape(n, opts.layout)
  local cols = #per
  local tops = { ids[1] }
  for c = 2, cols do
    local remaining = cols - c + 1
    tops[c] = split(tops[c - 1], "right", remaining / (remaining + 1), items[c])
    ids[c] = tops[c]
  end
  for c = 1, cols do
    local prev = tops[c]
    for r = 2, per[c] do
      local i = c + (r - 1) * cols
      local remaining = per[c] - r + 1
      prev = split(prev, "below", remaining / (remaining + 1), items[i])
      ids[i] = prev
    end
  end
  return ids
end

--- Split a string on a separator (plain), trimming items and dropping empty ones.
function U.split(s, sep)
  local out = {}
  for part in (s .. sep):gmatch("(.-)" .. sep:gsub("%p", "%%%0")) do
    part = part:match("^%s*(.-)%s*$")
    if part ~= "" then out[#out + 1] = part end
  end
  return out
end

--- Bind `keys` to `action` when `keys` is a non-empty string.
function U.bind(keys, action, args)
  if type(keys) == "string" and keys ~= "" then lb.bind(keys, action, args) end
end

return U
