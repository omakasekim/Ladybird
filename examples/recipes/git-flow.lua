-- recipes.git-flow: git status / diff / log / commit from the keyboard, shown in a split, using
-- only the git CLI (nothing is parsed; you see git's own output).
--
--   require("recipes.git-flow").setup { prefix = "ctrl+g" }
--   -- ctrl+g s  status    ctrl+g d  diff     ctrl+g a  staged diff
--   -- ctrl+g l  log       ctrl+g c  commit (pick: staged / all tracked / amend, then message)
--
-- Commands run in a shell pane labelled "git" below the current pane (made on first use) with
-- `git -C <the current pane's directory>`, so the pane can be reused across repos.
local lb = ladybird
local U = require("recipes.util")

local GF = {}
local opts = { label = "git", ratio = 0.4, log = "log --oneline --graph --decorate -n 30" }
GF.kinds = { "Commit staged changes", "Commit all tracked changes (-a)", "Amend the last commit" }

--- (repo root, origin pane) for an action context.
local function repo(ctx)
  local st = lb.state()
  local pane = U.ctx_pane(ctx, st)
  local p = pane and (st.panes or {})[pane]
  local cwd = p and p.cwd
  return cwd and U.repo_root(cwd), pane, st
end

--- The git pane (created below `origin` when missing).
local function git_pane(origin, st)
  local id = U.find_label(st, opts.label)
  if id then return id end
  return U.id(lb.call("pane.split", { target = origin, direction = "below", ratio = opts.ratio, label = opts.label }))
end

--- Type `git -C <root> <args>` into the git pane. Returns the command line, or nil.
function GF.git(ctx, args)
  local root, origin, st = repo(ctx)
  if not root then
    lb.notify { title = "git", body = "Not inside a git repository" }
    return nil
  end
  local line = "git -C " .. U.q(root) .. " " .. args
  lb.send(git_pane(origin, st), line .. "\r")
  return line
end

function GF.commit(ctx)
  local kind = lb.ui.pick { title = "Commit", items = GF.kinds }
  if not kind then return nil end
  local amend = kind == GF.kinds[3]
  local msg = lb.ui.input {
    title = amend and "New message (empty keeps the old one)" or "Commit message",
    placeholder = "fix: ...",
  }
  if msg == nil then return nil end
  if msg:match("^%s*$") and not amend then return nil end
  local args = "commit"
  if kind == GF.kinds[2] then args = args .. " -a" end
  if amend then args = args .. " --amend" end
  if msg:match("%S") then
    args = args .. " -m " .. U.q(msg)
  else
    args = args .. " --no-edit"
  end
  return GF.git(ctx, args)
end

function GF.setup(o)
  for k, v in pairs(o or {}) do opts[k] = v end
  local acts = {
    { "git.status", "Git: status in a split", "s", function(ctx) return GF.git(ctx, "status") end },
    { "git.diff", "Git: diff in a split", "d", function(ctx) return GF.git(ctx, "diff") end },
    { "git.diff_staged", "Git: staged diff in a split", "a", function(ctx) return GF.git(ctx, "diff --staged") end },
    { "git.log", "Git: recent history in a split", "l", function(ctx) return GF.git(ctx, opts.log) end },
    { "git.commit", "Git: commit (staged, all or amend)", "c", GF.commit },
  }
  for _, a in ipairs(acts) do
    lb.action(a[1], a[2], a[4])
    if opts.prefix then U.bind(opts.prefix .. " " .. a[3], a[1]) end
  end
  return GF
end

return GF
