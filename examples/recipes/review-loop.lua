-- recipes.review-loop: run the tests in a split; when they fail, hand the failing output to an
-- agent pane, wait for the agent to finish, and run the tests again (up to opts.rounds times).
--
--   require("recipes.review-loop").setup { test = "cargo test", key = "cmd+shift+v" }
--
-- The tests run in a shell pane labelled "tests" (made on first use, below the current pane).
-- With shell integration the last command block is sent; otherwise the last opts.lines lines.
-- The agent pane is opts.agent (a label), else the only agent pane in the tab, else you pick one.
local lb = ladybird
local U = require("recipes.util")

local R = {}
local opts = { test = "make test", label = "tests", rounds = 3, lines = 200, rerun = true }
-- The current loop: { tests, agent, round, phase = "testing" | "fixing" | nil }
R.run = {}

local function agent_panes(st, near)
  local tab = near and U.tab_of(st, near)
  local all, here = {}, {}
  for id, p in pairs(st.panes or {}) do
    if p.agent then
      all[#all + 1] = id
      if tab then
        for _, q in ipairs(U.layout_panes(tab.layout)) do
          if q == id then here[#here + 1] = id end
        end
      end
    end
  end
  table.sort(all)
  return here, all
end

local function choose_agent(st, origin)
  if opts.agent then return U.find_label(st, opts.agent) or opts.agent end
  local here, all = agent_panes(st, origin)
  if #here == 1 then return here[1] end
  local list = #here > 1 and here or all
  if #list == 0 then return nil end
  if #list == 1 then return list[1] end
  local items, by = {}, {}
  for _, id in ipairs(list) do
    local p = st.panes[id]
    local name = (p.label or id) .. " · " .. (p.title or p.agent)
    items[#items + 1] = name
    by[name] = id
  end
  local choice = lb.ui.pick { title = "Send test failures to which agent?", items = items }
  return choice and by[choice]
end

local function start_tests()
  local r = R.run
  r.phase = "testing"
  lb.send(r.tests, (r.test or opts.test) .. "\r")
end

--- The failing output: the last command block, else the last N lines.
function R.failure_text(pane)
  local ok, text = pcall(lb.capture, pane, { block = "last" })
  if ok and type(text) == "string" and text:match("%S") then return text end
  ok, text = pcall(lb.capture, pane, { lines = opts.lines })
  if ok and type(text) == "string" then return text end
  return ""
end

function R.message(test, text)
  return ("The tests failed (`%s`). Output of the last run:\n\n```\n%s\n```\n\nPlease fix the cause, then stop."):format(
    test, (text:gsub("%s+$", "")))
end

--- Start a loop from pane `origin`. Returns { tests, agent } or nil, why.
function R.start(origin, o)
  o = o or {}
  local st = lb.state()
  local agent = o.agent and (U.find_label(st, o.agent) or o.agent) or choose_agent(st, origin)
  if not agent then return nil, "no agent pane to send failures to" end
  local tests = U.find_label(st, opts.label)
  if not tests then
    tests = U.id(lb.call("pane.split", { target = origin, direction = "below", ratio = 0.35, label = opts.label }))
  end
  R.run = { tests = tests, agent = agent, round = 1, test = o.test or opts.test }
  start_tests()
  return { tests = tests, agent = agent }
end

local function on_status(ev)
  local r, state = R.run, ev.status and ev.status.state
  if not r.tests then return end
  if ev.pane == r.tests and r.phase == "testing" then
    if state == "failed" then
      r.phase = "fixing"
      local text = R.failure_text(r.tests)
      lb.send(r.agent, U.paste(R.message(r.test, text)))
      lb.send(r.agent, "\r")
      lb.notify { target = r.agent, title = "Tests failed", body = ("Round %d: sent to %s"):format(r.round, r.agent) }
    elseif state == "done" then
      r.phase = nil
      lb.notify { target = r.tests, title = "Tests pass", body = ("after %d round(s)"):format(r.round) }
    end
  elseif ev.pane == r.agent and r.phase == "fixing" and (state == "done" or state == "idle") then
    if opts.rerun and r.round < opts.rounds then
      r.round = r.round + 1
      start_tests()
    else
      r.phase = nil
      lb.notify { target = r.agent, title = "Review loop stopped", body = ("%d round(s), still failing"):format(r.round) }
    end
  end
end

local installed = false

function R.setup(o)
  for k, v in pairs(o or {}) do opts[k] = v end
  lb.action("review.run", "Run tests in a split; send failures to an agent", function(ctx, args)
    local st = lb.state()
    local res, why = R.start(U.ctx_pane(ctx, st), args or {})
    if not res then lb.notify { title = "Review loop", body = why } end
    return res
  end)
  lb.action("review.stop", "Stop the review loop", function()
    R.run = {}
  end)
  U.bind(opts.key, "review.run")
  if not installed then
    installed = true
    lb.on("pane.status", on_status)
  end
  return R
end

return R
