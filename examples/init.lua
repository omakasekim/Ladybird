-- examples/init.lua: an annotated Ladybird config that turns on the recipe library.
--
-- Copy it to ~/.ladybird/init.lua (or $LADYBIRD_HOME/init.lua) and run "Reload config"
-- from the palette. Every recipe is compiled into Ladybird, so `require("recipes.<name>")`
-- works without copying any other file. To change one, copy examples/recipes/<name>.lua to
-- ~/.ladybird/recipes/<name>.lua: a file there wins over the built-in copy.
--
-- Everything below is plain Lua on top of the documented API (crates/lb-config/README.md,
-- docs/recipes.md). Nothing here is a plugin; delete any block you don't want.

local lb = ladybird

-- One modifier prefix for the recipe keys: cmd+shift on macOS, ctrl+alt+shift elsewhere
-- (the default keymap already uses cmd+shift+d/f/r/w/p/o/h/c/s and ctrl+shift+letters).
local M = lb.platform == "macos" and "cmd+shift+" or "ctrl+alt+shift+"

-- Look and feel ------------------------------------------------------------------------------

lb.set {
  font = { family = "JetBrains Mono", size = 13 },
  scrollback_lines = 50000,
}

-- Day theme from 07:00, night theme from 19:00. The config reloads itself at the switch.
-- (Put any `lb.set { theme = ... }` of your own *after* this line if it should win.)
require("recipes.theme-schedule").setup {
  day = "Ladybird Day", night = "Ladybird Night", day_start = 7, night_start = 19,
}

-- Agents -------------------------------------------------------------------------------------

-- M+g: one agent per task in a tiled tab ("fix the flaky test; update the docs"), or the open
-- items of TASKS.md in the repo. Panes are labelled agent-1, agent-2, ... for `lb send` / `lb wait`.
-- "{task}" marks where the quoted task goes; without it the task is appended.
require("recipes.agent-grid").setup { agent = "claude {task}", key = M .. "g", layout = "grid" }

-- M+t: run the tests in a split; on failure the failing block is pasted into the agent pane,
-- and when the agent goes quiet the tests run again (3 rounds at most).
require("recipes.review-loop").setup { test = "cargo test", key = M .. "v", rounds = 3 }

-- A nudge (notification + Activity entry) when an agent has waited on you for 30 s.
require("recipes.notify-on-wait").setup { after = 30 }

-- Repos --------------------------------------------------------------------------------------

-- Project files: a repo's .ladybird.lua or ladybird.toml describes its standard layout.
-- auto = true: a fresh tab that cd's into a repo whose file you trusted gets that layout.
-- An untrusted file never runs by itself; "Open this repo's project layout" (M+l) asks first
-- and remembers the file's SHA-256 in ~/.ladybird/trusted.json. Editing the file asks again.
require("recipes.project").setup { auto = true, key = M .. "l" }

-- M+u: start the dev stack (server / watch / tests / logs) from the same project file in its
-- own tab; dev.restart and dev.stop are in the palette.
require("recipes.dev-stack").setup { key = M .. "u" }

-- cmd+g then s / d / a / l / c: git status, diff, staged diff, log, commit, in a split below.
require("recipes.git-flow").setup { prefix = lb.platform == "macos" and "cmd+g" or "ctrl+alt+g" }

-- Everything else ----------------------------------------------------------------------------

-- M+e: pick a host from ~/.ssh/config and `lb connect ssh` to it (its sessions join the
-- sidebar). Use command = "ssh {host}" for a plain shell instead.
require("recipes.ssh-hosts").setup { key = M .. "e" }

-- M+space: a dropdown scratch shell over the current pane; press again to hide it.
require("recipes.scratchpad").setup { key = M .. "space", height = 0.4 }

-- M+i: type into every pane of the tab at once (the tab title shows BROADCAST while it's on).
-- The extra binding sends ctrl+c to all of them.
require("recipes.broadcast-input").setup { key = M .. "i" }
lb.bind(lb.platform == "macos" and "cmd+alt+c" or "ctrl+alt+c", "broadcast.send", { text = "\3", enter = false })

-- Do your hands know herdr? Its keys (ctrl+b, then c, v, h j k l, ...) are the one recipe that binds
-- keys by itself, so it is not switched on here (docs/moving-from-herdr.md).
-- require("recipes.herdr-keys").setup {}

-- Your own glue ------------------------------------------------------------------------------

-- Restart agents with their own resume command after a reboot.
lb.resume_rule("claude", { "claude", "--continue" })

-- Timers are part of the API too: ladybird.after(seconds, fn), ladybird.every(seconds, fn),
-- ladybird.cancel(id). For example, a gentle reminder every hour while something is failing:
--
-- lb.every(3600, function()
--   for id, p in pairs(lb.state().panes) do
--     if p.status.state == "failed" then lb.notify { target = id, title = "Still failing", body = p.title } end
--   end
-- end)
