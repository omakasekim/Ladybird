-- recipes.herdr-keys: the keys of herdr, for hands that know them.
--
--   require("recipes.herdr-keys").setup {}                      -- ctrl+b first, as in herdr
--   require("recipes.herdr-keys").setup { prefix = "ctrl+a" }   -- another first key for all of them
--
-- Press the first key, let go, then press the second one. Pressed twice, the first key goes to the
-- program in the pane. Unlike the other recipes this one binds keys by itself, since that is all it
-- does. To change one of them, bind or unbind it after this line:
--   ladybird.unbind("ctrl+b q")
-- What herdr has and Ladybird has not is not bound: docs/moving-from-herdr.md.
local lb = ladybird
local U = require("recipes.util")

local K = {}
local opts = { prefix = "ctrl+b" }

-- Second key, action, arguments. The names on the right are those of herdr's configuration.
K.keys = {
  { "shift+/", "palette.open" }, -- help: every action with its key
  { "s", "settings.open" }, -- settings
  { "q", "app.quit" }, -- detach: the sessions keep running
  { "shift+r", "config.reload" }, -- reload_config
  { "o", "agents.next" }, -- open_notification_target
  { "w", "session.picker" }, -- workspace_picker
  { "g", "session.picker" }, -- goto
  { "shift+n", "session.new" }, -- new_workspace
  { "shift+w", "session.rename" }, -- rename_workspace
  { "shift+d", "session.close" }, -- close_workspace
  { "c", "tab.new" }, -- new_tab
  { "shift+t", "tab.rename" }, -- rename_tab
  { "p", "tab.prev" }, -- previous_tab
  { "n", "tab.next" }, -- next_tab
  { "shift+x", "tab.close" }, -- close_tab
  { "shift+p", "herdr.pane.rename" }, -- rename_pane
  { "e", "copy_mode.open" }, -- edit_scrollback: here with the keys of vi, without an editor
  { "h", "pane.focus.left" }, -- focus_pane_left
  { "j", "pane.focus.down" }, -- focus_pane_down
  { "k", "pane.focus.up" }, -- focus_pane_up
  { "l", "pane.focus.right" }, -- focus_pane_right
  { "tab", "herdr.pane.next" }, -- cycle_pane_next
  { "shift+tab", "herdr.pane.prev" }, -- cycle_pane_previous
  { "v", "split.right" }, -- split_vertical
  { "minus", "split.below" }, -- split_horizontal
  { "x", "pane.close" }, -- close_pane
  { "z", "pane.zoom" }, -- zoom
  { "r", "mode.enter", { name = "resize" } }, -- resize_mode
  { "b", "sidebar.toggle" }, -- toggle_sidebar
}
for i = 1, 9 do
  K.keys[#K.keys + 1] = { tostring(i), "tab.goto", { index = i - 1 } } -- switch_tab
end

--- Focus the pane `step` places further in the tab of `from`, round and round. Returns its id, or
--- nil when the tab has no other pane.
function K.cycle(from, step)
  local tab = from and U.tab_of(lb.state(), from)
  local panes = tab and U.layout_panes(tab.layout) or {}
  if #panes < 2 then return nil end
  for i, id in ipairs(panes) do
    if id == from then
      local to = panes[(i - 1 + step) % #panes + 1]
      lb.call("pane.focus", { target = to })
      return to
    end
  end
  return nil
end

--- Ask for the name of a pane; an empty answer takes the name away. Returns the answer.
function K.rename(pane)
  local p = pane and (lb.state().panes or {})[pane]
  if not p then return nil end
  local name = lb.ui.input { title = "Name of the pane (empty: no name)", placeholder = p.label }
  if name then lb.call("pane.label", { target = pane, label = name }) end
  return name
end

--- What a program gets when the first key itself is pressed. Only ctrl with a letter has such a byte.
function K.byte(prefix)
  local letter = prefix:lower():match("^ctrl%+(%l)$")
  return letter and string.char(letter:byte() - 96) or nil
end

function K.setup(o)
  for k, v in pairs(o or {}) do opts[k] = v end
  local prefix = opts.prefix
  if type(prefix) ~= "string" or not prefix:find("%S") then
    -- Without it the second keys alone would run the actions while you type.
    error('herdr-keys: prefix must be a key, for example "ctrl+b"', 2)
  end
  lb.action("herdr.pane.next", "Next pane of the tab", function(ctx)
    return K.cycle(U.ctx_pane(ctx), 1)
  end)
  lb.action("herdr.pane.prev", "Previous pane of the tab", function(ctx)
    return K.cycle(U.ctx_pane(ctx), -1)
  end)
  lb.action("herdr.pane.rename", "Rename the pane", function(ctx)
    return K.rename(U.ctx_pane(ctx))
  end)
  for _, k in ipairs(K.keys) do lb.bind(prefix .. " " .. k[1], k[2], k[3]) end
  local byte = K.byte(prefix)
  if byte then
    lb.action("herdr.prefix", "Send " .. prefix .. " to the program in the pane", function(ctx)
      lb.send(U.ctx_pane(ctx), byte)
    end)
    lb.bind(prefix .. " " .. prefix, "herdr.prefix")
  end
  return K
end

return K
