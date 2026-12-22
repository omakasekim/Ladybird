-- recipes.broadcast-input: type the same thing into every pane of a tab.
--
--   require("recipes.broadcast-input").setup { key = "cmd+shift+i" }
--
-- broadcast.start opens a prompt; each line you enter is typed (with Enter) into all panes of
-- the tab. While the mode is on, the tab title reads "BROADCAST · <title>" and the prompt says
-- how many panes it reaches, so it is always visible. An empty line or escape ends it.
-- broadcast.send { text = "..." } sends once without the mode (bind it, or `lb call`):
--   ladybird.bind("cmd+alt+c", "broadcast.send", { text = "\3", enter = false })  -- ctrl+c to all
local lb = ladybird
local U = require("recipes.util")

local B = {}
B.prefix = "BROADCAST · "
B.active = {} -- tab id -> original title

local function tab_panes(st, from)
  local tab = from and U.tab_of(st, from)
  if not tab then tab = U.active_tab(st) end
  if not tab then return nil, {} end
  return tab, U.layout_panes(tab.layout)
end

--- Send `text` to every pane in the tab of `from`. Returns the panes reached.
function B.send(from, text, enter)
  local _, panes = tab_panes(lb.state(), from)
  local data = text .. (enter == false and "" or "\r")
  for _, id in ipairs(panes) do lb.send(id, data) end
  return panes
end

local function set_indicator(tab, on)
  if on then
    B.active[tab.id] = tab.title or ""
    lb.call("tab.rename", { tab = tab.id, title = B.prefix .. (tab.title or "") })
  else
    lb.call("tab.rename", { tab = tab.id, title = B.active[tab.id] or "" })
    B.active[tab.id] = nil
  end
end

--- The interactive mode (needs a GUI to answer the prompts). Returns lines sent.
function B.start(from)
  local tab, panes = tab_panes(lb.state(), from)
  if not tab or B.active[tab.id] then return 0 end
  set_indicator(tab, true)
  local sent = 0
  local ok, err = pcall(function()
    while true do
      local line = lb.ui.input {
        title = ("Broadcast to %d panes (empty line or escape to stop)"):format(#panes),
        placeholder = "command for every pane",
        timeout = 600,
      }
      if not line or line == "" then break end
      B.send(from or panes[1], line)
      sent = sent + 1
    end
  end)
  set_indicator(tab, false)
  if not ok then error(err, 0) end
  return sent
end

function B.setup(o)
  o = o or {}
  lb.action("broadcast.start", "Broadcast input to every pane in the tab", function(ctx)
    return B.start(U.ctx_pane(ctx))
  end)
  lb.action("broadcast.send", "Send text to every pane in the tab", function(ctx, args)
    if not args or type(args.text) ~= "string" then return nil end
    return B.send(U.ctx_pane(ctx), args.text, args.enter)
  end)
  U.bind(o.key, "broadcast.start")
  return B
end

return B
