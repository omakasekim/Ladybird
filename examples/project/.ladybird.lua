-- .ladybird.lua: the same idea as ladybird.toml, but code. It runs with the full ladybird API
-- once you trust it, and gets `project = { root, file }`.
-- Return a layout table, a function returning one, or nothing (after doing things yourself).
local agent = os.getenv("LADYBIRD_AGENT") or "claude"

return {
  name = "api",
  layout = "columns",
  panes = {
    { label = "api", command = "cargo run" },
    { label = "api-tests", command = "cargo watch -x test" },
    { label = "api-agent", command = agent },
  },
}
