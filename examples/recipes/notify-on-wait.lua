-- recipes.notify-on-wait: a native notification plus an Activity entry when an agent has been
-- waiting on you for more than 30 s (Ladybird already flags the moment it starts waiting; this
-- is the nudge for when you missed it).
--
--   require("recipes.notify-on-wait").setup { after = 30, repeat_every = nil, agents_only = true }
--
-- opts.after: seconds of waiting before the nudge. opts.repeat_every: nudge again every N s
-- while it keeps waiting (off by default). opts.agents_only = false also covers plain programs.
local lb = ladybird

local W = {}
local opts = { after = 30, agents_only = true }
W.timers = {} -- pane -> timer id

local function cancel(pane)
  local t = W.timers[pane]
  if t then
    lb.cancel(t)
    W.timers[pane] = nil
  end
end

local function name_of(p, id)
  return p.label or (p.agent and p.agent ~= "other" and p.agent) or p.title or id
end

local function fire(pane, since)
  W.timers[pane] = nil
  local st = lb.state()
  local p = (st.panes or {})[pane]
  if not p or not p.status or p.status.state ~= "waiting" then return end
  if since and p.status.since and p.status.since ~= since then return end
  if opts.agents_only and not p.agent then return end
  local waited = since and (os.time() - since) or opts.after
  local secs = math.max(waited, opts.after)
  lb.notify {
    target = pane,
    title = name_of(p, pane) .. " is waiting for you",
    body = (p.status.reason and (p.status.reason .. " · ") or "") .. ("waiting %d s"):format(math.floor(secs)),
  }
  if opts.repeat_every then
    W.timers[pane] = lb.after(opts.repeat_every, function() fire(pane, since) end)
  end
end

local function on_status(ev)
  local pane, s = ev.pane, ev.status or {}
  cancel(pane)
  if s.state == "waiting" then
    W.timers[pane] = lb.after(opts.after, function() fire(pane, s.since) end)
  end
end

local installed = false

function W.setup(o)
  for k, v in pairs(o or {}) do opts[k] = v end
  if not installed then
    installed = true
    lb.on("pane.status", on_status)
    lb.on("pane.exited", function(ev) cancel(ev.pane) end)
  end
  return W
end

return W
