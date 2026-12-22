-- recipes.project: per-repo project files with trust-on-first-use.
--
-- A repo can carry `.ladybird.lua` or `ladybird.toml` in its root. Either one describes the
-- repo's standard layout (named panes with commands). Ladybird runs a project file only after
-- you trusted it; the SHA-256 of the trusted content is stored in $LADYBIRD_HOME/trusted.json,
-- and any edit to the file asks again.
--
--   require("recipes.project").setup { auto = true }
--
-- ladybird.toml:
--   name = "shop"
--   layout = "grid"            # grid | columns | rows
--   [[pane]]
--   label = "server"
--   command = "npm run dev"
--   [[pane]]
--   label = "tests"
--   command = "npm test -- --watch"
--   cwd = "web"                # relative to the repo root
--
-- .ladybird.lua returns the same shape as a table (or a function(project) returning it), or
-- returns nothing after calling the ladybird API itself. It runs with the full API: it is code.
local lb = ladybird
local U = require("recipes.util")
local TOML = require("recipes.toml")

local P = {}
P.files = { ".ladybird.lua", "ladybird.toml" }
P.trust_items = { "Trust and run", "Run once", "Don't run" }

--- The project file for `dir`: looked up in the repo root (nearest `.git` above `dir`), else in
--- `dir` itself. Returns path, root.
function P.find(dir)
  if not dir then return nil end
  local roots = {}
  local repo = U.repo_root(dir)
  if repo then roots[#roots + 1] = repo end
  if repo ~= dir then roots[#roots + 1] = dir end
  for _, root in ipairs(roots) do
    for _, f in ipairs(P.files) do
      local p = U.join(root, f)
      if U.exists(p) then return p, root end
    end
  end
  return nil
end

--- Read `path` and make sure it is trusted, asking with ui.pick when it is not.
--- opts.prompt = false: never ask (untrusted files are refused).
--- Returns the trust record { path, sha256, status, source } or nil, reason.
function P.confirm(path, opts)
  opts = opts or {}
  local rec, e = lb.trust.read(path)
  if not rec then return nil, e end
  if rec.status == "trusted" then return rec end
  if opts.prompt == false then return nil, "untrusted" end
  local what = rec.status == "changed" and "Project file changed since you trusted it: "
    or "Run this repo's project file? "
  local choice = lb.ui.pick {
    title = what .. rec.path .. " (sha256 " .. rec.sha256:sub(1, 12) .. ")",
    items = P.trust_items,
  }
  if choice == P.trust_items[1] then
    lb.trust.allow(rec.path, rec.sha256)
    return rec
  elseif choice == P.trust_items[2] then
    return rec
  end
  return nil, "declined"
end

local function check_item(item, i, root)
  if type(item) ~= "table" then error(("pane %d must be a table"):format(i), 0) end
  local cmd = item.command or item.cmd
  if cmd ~= nil and type(cmd) ~= "string" and type(cmd) ~= "table" then
    error(("pane %d: command must be a string or a list"):format(i), 0)
  end
  if item.label ~= nil and type(item.label) ~= "string" then
    error(("pane %d: label must be a string"):format(i), 0)
  end
  local cwd = root
  if item.cwd ~= nil then
    if type(item.cwd) ~= "string" then error(("pane %d: cwd must be a string"):format(i), 0) end
    cwd = U.join(root, item.cwd)
  end
  return { label = item.label or item.name, command = cmd, cwd = cwd, env = item.env }
end

--- A project table ({name?, layout?, panes|pane}) with defaults applied and cwd resolved.
function P.normalize(t, root)
  local list = t.panes or t.pane or {}
  local spec = {
    name = t.name or U.basename(root),
    layout = t.layout or "grid",
    root = root,
    panes = {},
  }
  if spec.layout ~= "grid" and spec.layout ~= "columns" and spec.layout ~= "rows" then
    error("layout must be grid, columns or rows", 0)
  end
  for i, item in ipairs(list) do spec.panes[i] = check_item(item, i, root) end
  if #spec.panes > 16 then error("at most 16 panes per project", 0) end
  return spec
end

--- Evaluate a trusted record into a spec (or nil when a .ladybird.lua did its own thing).
function P.spec(rec, root)
  if rec.path:match("%.toml$") then return P.normalize(TOML.decode(rec.source), root) end
  local project = { root = root, file = rec.path }
  local env = setmetatable({ project = project }, { __index = _G })
  local chunk, e = load(rec.source, "@" .. rec.path, "t", env)
  if not chunk then error(e, 0) end
  local r = chunk()
  if type(r) == "function" then r = r(project) end
  if type(r) == "table" then return P.normalize(r, root) end
  return nil
end

--- Lay out a spec. opts.first = a pane to reuse as the first slot, opts.title.
function P.apply(spec, opts)
  opts = opts or {}
  if #spec.panes == 0 then return {} end
  local st = lb.state()
  local taken, items = {}, {}
  for i, p in ipairs(spec.panes) do
    items[i] = {
      command = p.command, cwd = p.cwd, env = p.env,
      label = p.label and U.unique_label(st, p.label, taken) or nil,
    }
  end
  return U.tile(items, { first = opts.first, title = opts.title or spec.name, layout = spec.layout })
end

local function cwd_of(ctx, st)
  local pane = U.ctx_pane(ctx, st)
  local p = pane and (st.panes or {})[pane]
  return p and p.cwd, pane
end

--- Open the project layout for the pane in ctx (or opts.dir). In place when that pane is alone
--- in its tab (and opts.new_tab is not set), else in a new tab. Returns pane ids, or nil, why.
function P.open(ctx, opts)
  opts = opts or {}
  local st = lb.state()
  local dir, pane = cwd_of(ctx, st)
  dir = opts.dir or dir
  local path, root = P.find(dir)
  if not path then return nil, "no .ladybird.lua or ladybird.toml in " .. tostring(dir) end
  local rec, why = P.confirm(path, { prompt = opts.prompt })
  if not rec then return nil, why end
  local spec = P.spec(rec, root)
  if not spec then return {}, "ran " .. rec.path end
  local first
  if not opts.new_tab and pane then
    local tab = U.tab_of(st, pane)
    if tab and #U.layout_panes(tab.layout) == 1 then first = pane end
  end
  return P.apply(spec, { first = first, title = opts.title })
end

local installed = false

--- opts.auto: when a pane alone in its tab enters a repo with a trusted project file, lay it
--- out in place (once per repo per server run). Untrusted files get one notification instead.
function P.setup(opts)
  opts = opts or {}
  lb.action("project.open", "Open this repo's project layout (.ladybird.lua / ladybird.toml)",
    function(ctx)
      local ids, why = P.open(ctx)
      if not ids then lb.notify { title = "Project", body = why } end
      return ids
    end)
  lb.action("project.forget", "Forget the trusted project file of this repo", function(ctx)
    local st = lb.state()
    local path = P.find((cwd_of(ctx, st)))
    if path then return lb.trust.forget(path) end
    return false
  end)
  U.bind(opts.key, "project.open")
  if opts.auto and not installed then
    installed = true
    local seen = {}
    lb.on("pane.cwd", function(ev)
      local path, root = P.find(ev.cwd)
      if not path or seen[root] then return end
      local st = lb.state()
      local p = (st.panes or {})[ev.pane]
      local tab = U.tab_of(st, ev.pane)
      if not p or p.agent or not tab or #U.layout_panes(tab.layout) ~= 1 then return end
      seen[root] = true
      local ids, why = P.open({ pane = ev.pane }, { dir = ev.cwd, prompt = false })
      if not ids and why == "untrusted" then
        lb.notify {
          target = ev.pane,
          title = "Project file in " .. U.basename(root),
          body = "Run \"Open this repo's project layout\" from the palette to review and trust it.",
        }
      end
    end)
  end
  return P
end

return P
