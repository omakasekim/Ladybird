-- recipes.ssh-hosts: pick a host from ~/.ssh/config and connect to it.
--
--   require("recipes.ssh-hosts").setup { key = "cmd+shift+e" }
--
-- The default command is `lb connect ssh {host}`: it starts (or finds) ladybirdd on that host
-- over SSH, forwards its socket and registers it in servers.json, so its sessions show up next
-- to the local ones. It runs in a pane so SSH can ask for a passphrase or host key.
-- Set opts.command = "ssh {host}" for a plain SSH shell. Host patterns with * or ? and negated (!) entries are skipped; `Include`
-- lines with plain paths are followed (globs are not).
local lb = ladybird
local U = require("recipes.util")

local S = {}
local opts = { command = "lb connect ssh {host}" }

local function home()
  return os.getenv("HOME") or ""
end

local function expand(p)
  if p:sub(1, 2) == "~/" then return home() .. p:sub(2) end
  if p:sub(1, 1) ~= "/" then return home() .. "/.ssh/" .. p end
  return p
end

local function words(s)
  local out = {}
  for w in s:gmatch('"([^"]*)"') do out[#out + 1] = w end
  s = s:gsub('"[^"]*"', "")
  for w in s:gmatch("%S+") do out[#out + 1] = w end
  return out
end

local function scan(path, out, seen, depth)
  if depth > 4 or seen[path] then return end
  seen[path] = true
  local f = io.open(path, "r")
  if not f then return end
  for line in f:lines() do
    line = line:gsub("#.*$", "")
    local key, rest = line:match("^%s*(%S-)%s*[=%s]%s*(.-)%s*$")
    if key then
      key = key:lower()
      if key == "host" then
        for _, h in ipairs(words(rest)) do
          if not h:find("[*?!]") and not out.set[h] then
            out.set[h] = true
            out.list[#out.list + 1] = h
          end
        end
      elseif key == "include" then
        for _, inc in ipairs(words(rest)) do
          if not inc:find("[*?%[]") then scan(expand(inc), out, seen, depth + 1) end
        end
      end
    end
  end
  f:close()
end

--- Host aliases in an ssh config file (default ~/.ssh/config), in file order.
function S.hosts(path)
  local out = { list = {}, set = {} }
  scan(path or (home() .. "/.ssh/config"), out, {}, 0)
  return out.list
end

--- The command that connects to `host`.
function S.command(host)
  return (opts.command:gsub("{host}", function() return U.q(host) end))
end

--- Connect to `host` in a new tab labelled ssh-<host>. Returns the pane id.
function S.connect(host)
  local st = lb.state()
  return U.id(lb.run { command = S.command(host), label = U.unique_label(st, "ssh-" .. host), split = "tab" })
end

function S.setup(o)
  for k, v in pairs(o or {}) do opts[k] = v end
  lb.action("ssh.connect", "Connect to a host from ~/.ssh/config", function(_, args)
    local host = args and args.host
    if not host then
      local hosts = S.hosts(opts.config)
      if #hosts == 0 then
        lb.notify { title = "SSH hosts", body = "No hosts in " .. (opts.config or "~/.ssh/config") }
        return nil
      end
      host = lb.ui.pick { title = "Connect to", items = hosts }
    end
    if not host then return nil end
    return S.connect(host)
  end)
  U.bind(opts.key, "ssh.connect")
  return S
end

return S
