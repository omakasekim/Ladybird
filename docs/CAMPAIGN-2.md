# Ladybird campaign 2 (v0.2.0): frontier upgrades, headless only

Read docs/AGENT-BRIEF.md and docs/ARCHITECTURE.md first. All their rules apply, plus these, which override anything else:

## HARD RULE: nothing on the user's screen
The user is using the laptop. Never open, launch or focus any window or app.
- Forbidden: `open`, running the `ladybird` GUI binary or Ladybird.app, osascript, screencapture, CGEvent or simulated keys/clicks, browsers, notifications (set LADYBIRD_NO_OSASCRIPT=1 everywhere), audio, tests/e2e/run.sh, and bench scripts that launch apps.
- Allowed: cargo build/test/clippy/bench; headless ladybirdd plus `lb` in a temp LADYBIRD_HOME; offscreen wgpu rendering to a texture, with no window/surface, for render tests and benchmarks.
- Antigravity workers get this rule verbatim in their prompt.
- If a check would need a screen, skip it and list it under "not visually verified".

## Workers
You may run up to 6 Antigravity workers at once (user: "spawn the shit out of antigravity"), in exactly this form, as their own background Bash call:
`agy --model gemini-helium-high --print-timeout 40m --add-dir ~/Documents/Ladybird -p "<task>" > ~/Documents/Ladybird/.scratch/<you>/wN.log 2>&1`
- Give each worker disjoint files inside your ownership.
- Review every line yourself and run the tests yourself.
- Claude subagents are also allowed. Pass this whole file to them.

## Keep the laptop usable
Prefix every cargo/build/test/fuzz command (yours and workers') with `nice -n 15`, and set `CARGO_BUILD_JOBS=4`.
Workers use the shared `target/` (no per-worker target dirs: disk). At most 2 fuzz jobs machine-wide.

## Shared files
- Several agents touch lb-server, lb-proto and lb-gui, so use small `Edit` changes, never whole-file rewrites of files outside your ownership.
- Re-read a file right before editing it.
- Log every cross-boundary change in docs/CONTRACT-CHANGES.md, tagged with your name.
- lb-proto changes must be additive.
- Don't commit or push; the lead integrates.
- Log progress in docs/agents/<name>-v2.md.

## Ownership (v0.2.0)
| Agent | Owns |
|---|---|
| perf | lb-server pty.rs/conn.rs/server.rs (threading, memory); lb-gui app.rs, term/, input/ (feed/render path, idle, latency); offscreen render benches |
| remote | lb-server net.rs (TLS); lb-gui net/; lb-cli connect/forward/upload modules |
| agents | lb-server api.rs additions for the session tree / MCP; lb-cli new `mcp`/`tree`/`agent` modules; skills/ |
| graphics | lb-term images/graphics modules and snapshot gaps; lb-gui render/ image pipeline |
| hardening | fuzz/ (cargo-fuzz targets), tests across crates, security fixes (small edits), docs/SECURITY.md |
| platforms | cfg-gated platform modules (`*/linux.rs`, `*/windows.rs`), packaging/linux, docs/platforms.md |
| workflows | examples/ (Lua recipes, configs), lb-config recipe loader (additive), docs/recipes.md |
| polish | lb-gui chrome/, theme/, app/macos.rs; lb-config; README.md, CHANGELOG.md, docs/ (non-agent) |

## Done means
fmt plus `clippy --workspace --all-targets -D warnings` clean and `cargo test --workspace` green (run with LADYBIRD_NO_OSASCRIPT=1), plus your own new tests. Finish with a short report: what changed, numbers, tests, what wasn't verified.
