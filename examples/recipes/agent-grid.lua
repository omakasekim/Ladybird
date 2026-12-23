-- recipes.agent-grid: spawn one agent per task in a tiled tab.
--
--   require("recipes.agent-grid").setup { agent = "claude", key = "cmd+shift+g" }
--
-- The action asks for tasks (separated by ";"), or offers the open items of TASKS.md in the
-- pane's directory ("- [ ] task", "- task", "* task", "1. task"). Each agent gets a label
-- agent-1, agent-2, ... so `lb send agent-2 ...` and `lb wait agent-2` work.
-- From a script: `lb do -e 'require("recipes.agent-grid").spawn({"fix the flaky test", "update docs"})'`.
--
-- opts.agent: the command; "{task}" is replaced by the quoted task, else the task is appended.
-- opts.layout: grid (default), columns or rows. opts.max: cap (default 12).
local lb = ladybird
local U = require("recipes.util")

local G = {}
local opts = { agent = "claude", layout = "grid", title = "agents", max = 12, tasks_file = "TASKS.md" }

function G.command(task, agent)
  agent = agent or opts.agent
  if agent:find("{task}", 1, true) then
    return (agent:gsub("{task}", function() return U.q(task) end))
  end
  return agent .. " " .. U.q(task)
end

--- Open tasks in a markdown list.
function G.read_tasks(path)
  local f = io.open(path, "r")
  if not f then return {} end
  local out = {}
  for line in f:lines() do
    local t = line:match("^%s*[-*]%s+%[ %]%s+(.-)%s*$")
      or (not line:match("^%s*[-*]%s+%[") and line:match("^%s*[-*]%s+(.-)%s*$"))
      or line:match("^%s*%d+[.)]%s+(.-)%s*$")
    if t and t ~= "" then out[#out + 1] = t end
  end
  f:close()
  return out
end

--- Spawn agents for `tasks` (a list or a ";"-separated string). Returns pane ids.
function G.spawn(tasks, o)
  o = o or {}
  if type(tasks) == "string" then tasks = U.split(tasks, ";") end
  local max = o.max or opts.max
  if #tasks > max then
    lb.notify { title = "Agent grid", body = ("%d tasks; starting the first %d"):format(#tasks, max) }
  end
  local st = lb.state()
  local taken, items = {}, {}
  for i = 1, math.min(#tasks, max) do
    items[i] = {
      command = G.command(tasks[i], o.agent),
      label = U.unique_label(st, "agent-" .. i, taken),
      cwd = o.cwd,
    }
  end
  return U.tile(items, { title = o.title or opts.title, layout = o.layout or opts.layout })
end

local function pick_tasks(ctx, args)
  local st = lb.state()
  local pane = U.ctx_pane(ctx, st)
  local cwd = pane and (st.panes or {})[pane] and st.panes[pane].cwd
  if args and args.tasks then return args.tasks, args.cwd or cwd end
  if cwd then
    local file = U.join(U.repo_root(cwd) or cwd, opts.tasks_file)
    local tasks = G.read_tasks(file)
    if #tasks > 0 then
      local use = ("Spawn %d agents from %s"):format(math.min(#tasks, opts.max), opts.tasks_file)
      local choice = lb.ui.pick { title = "Agent grid", items = { use, "Type tasks instead" } }
      if choice == use then return tasks, cwd end
      if choice == nil then return nil end
    end
  end
  local typed = lb.ui.input { title = "Tasks for the agents (separate with ;)", placeholder = "fix the login test; write the changelog" }
  if not typed or typed:match("^%s*$") then return nil end
  return typed, cwd
end

function G.setup(o)
  for k, v in pairs(o or {}) do opts[k] = v end
  lb.action("agents.grid", "Spawn agents in a grid from a task list", function(ctx, args)
    local tasks, cwd = pick_tasks(ctx, args)
    if not tasks then return nil end
    return G.spawn(tasks, { cwd = cwd })
  end)
  U.bind(opts.key, "agents.grid")
  return G
end

return G
