-- recipes.dev-stack: start a repo's server / watch / test / logs panes, with labels, from its
-- project file (`ladybird.toml` or `.ladybird.lua` in the repo root; see recipes.project).
-- The file runs only after you trust it (ui.pick prompt; hash kept in trusted.json).
--
--   require("recipes.dev-stack").setup { key = "cmd+shift+u" }
--
-- Actions: dev.start (new tab, or focus the running stack), dev.restart, dev.stop.
-- With no project file, opts.default is used if given, e.g.
--   default = { { label = "server", command = "make run" }, { label = "logs", command = "tail -f log/dev.log" } }
local lb = ladybird
local U = require("recipes.util")
local P = require("recipes.project")

local D = { stacks = {} } -- root -> { ids = {...}, name = ... }

local opts = {}

local function live(ids)
  local st = lb.state()
  local out = {}
  for _, id in ipairs(ids) do
    if (st.panes or {})[id] then out[#out + 1] = id end
  end
  return out, st
end

local function cwd(ctx)
  local st = lb.state()
  local pane = U.ctx_pane(ctx, st)
  local p = pane and (st.panes or {})[pane]
  return p and p.cwd
end

--- Start the stack for `dir`. Returns pane ids, or nil, reason.
function D.start(dir)
  local path, root = P.find(dir)
  local spec
  if path then
    local rec, why = P.confirm(path, { root = root })
    if not rec then return nil, why end
    spec = P.spec(rec, root)
    if not spec then return {}, "ran " .. rec.path end
  elseif opts.default then
    root = U.repo_root(dir) or dir
    spec = P.normalize({ panes = opts.default }, root)
  else
    return nil, "no ladybird.toml or .ladybird.lua in " .. tostring(dir)
  end
  local running = D.stacks[root] and live(D.stacks[root].ids) or {}
  if #running > 0 then
    -- Already up: bring it forward instead of starting a second copy.
    lb.call("pane.focus", { target = running[1] })
    return running
  end
  local ids = P.apply(spec, { title = spec.name .. " dev" })
  D.stacks[root] = { ids = ids, name = spec.name }
  return ids
end

local function stack_for(dir)
  local _, root = P.find(dir)
  root = root or U.repo_root(dir) or dir
  local s = D.stacks[root]
  return s and live(s.ids) or {}
end

function D.restart(dir)
  local ids = stack_for(dir)
  for _, id in ipairs(ids) do lb.call("pane.restart", { target = id }) end
  return ids
end

function D.stop(dir)
  local ids = stack_for(dir)
  for _, id in ipairs(ids) do lb.call("pane.close", { target = id }) end
  return ids
end

function D.setup(o)
  opts = o or {}
  local function report(ids, why)
    if not ids then lb.notify { title = "Dev stack", body = why } end
    return ids
  end
  lb.action("dev.start", "Start the dev stack (server, watch, tests, logs) from the project file",
    function(ctx) return report(D.start(cwd(ctx))) end)
  lb.action("dev.restart", "Restart every pane of the dev stack",
    function(ctx) return D.restart(cwd(ctx)) end)
  lb.action("dev.stop", "Stop the dev stack (close its panes)",
    function(ctx) return D.stop(cwd(ctx)) end)
  U.bind(opts.key, "dev.start")
  return D
end

return D
