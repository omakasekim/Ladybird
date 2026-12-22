-- recipes.scratchpad: a dropdown pane you toggle with one key.
--
--   require("recipes.scratchpad").setup { key = "cmd+shift+space", height = 0.4, command = nil }
--
-- First press: a pane labelled "scratch" drops in above the current one and takes focus.
-- Next press: it slides away (the pane you came from is zoomed, so the scratch shell keeps
-- running with its history) and focus goes back. Press again to bring it back. If the scratch
-- pane lives in another tab, the key jumps to it.
local lb = ladybird
local U = require("recipes.util")

local SP = {}
local opts = { label = "scratch", height = 0.4 }
SP.origin = {} -- tab id -> the pane focus returns to

local function others(tab, scratch)
  local out = {}
  for _, id in ipairs(U.layout_panes(tab.layout)) do
    if id ~= scratch then out[#out + 1] = id end
  end
  return out
end

--- Toggle from pane `from`. Returns "opened" | "shown" | "hidden" | "jumped" | nil.
function SP.toggle(from)
  local st = lb.state()
  local scratch = U.find_label(st, opts.label)
  if not scratch then
    local id = U.id(lb.call("pane.split", {
      target = from, direction = "above", ratio = opts.height, label = opts.label, command = opts.command,
    }))
    local tab = U.tab_of(lb.state(), id)
    if tab then SP.origin[tab.id] = from end
    lb.call("pane.focus", { target = id })
    return "opened"
  end
  local tab, session = U.tab_of(st, scratch)
  if not tab then return nil end
  local from_tab = from and U.tab_of(st, from)
  if not from_tab or from_tab.id ~= tab.id then
    lb.call("tab.focus", { tab = tab.id })
    lb.call("pane.focus", { target = scratch })
    return "jumped", session
  end
  local rest = others(tab, scratch)
  if #rest == 0 then return nil end
  local back = SP.origin[tab.id]
  local valid = false
  for _, id in ipairs(rest) do
    if id == back then valid = true end
  end
  if not valid then back = (from ~= scratch and from) or rest[1] end
  if tab.zoomed and tab.zoomed ~= scratch then
    -- Hidden behind a zoomed pane: bring it back.
    lb.call("pane.zoom", { target = tab.zoomed, on = false })
    lb.call("pane.focus", { target = scratch })
    return "shown"
  end
  SP.origin[tab.id] = back
  lb.call("pane.zoom", { target = back, on = true })
  lb.call("pane.focus", { target = back })
  return "hidden"
end

function SP.setup(o)
  for k, v in pairs(o or {}) do opts[k] = v end
  lb.action("scratchpad.toggle", "Toggle the dropdown scratch pane", function(ctx)
    return SP.toggle(U.ctx_pane(ctx))
  end)
  U.bind(opts.key, "scratchpad.toggle")
  return SP
end

return SP
