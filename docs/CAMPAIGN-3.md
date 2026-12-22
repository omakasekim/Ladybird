# Ladybird campaign 3 (v0.3.0): headless only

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
Prefix every cargo/build/test/fuzz command (yours and workers') with `nice -n 15`, and set `CARGO_BUILD_JOBS=3`.
Workers use the shared `target/` (no per-worker target dirs: disk). At most 2 fuzz jobs machine-wide.

## Shared files
- Several agents touch lb-server, lb-proto and lb-gui, so use small `Edit` changes, never whole-file rewrites of files outside your ownership.
- Re-read a file right before editing it.
- Log every cross-boundary change in docs/CONTRACT-CHANGES.md, tagged with your name.
- lb-proto changes must be additive.
- Don't commit or push; the lead integrates.
- Log progress in docs/agents/<name>-v3.md.

## Ownership (v0.3.0)
| Agent | Owns |
|---|---|
| latency | lb-gui term/ + app.rs parse-thread split, input path; lb-server Linux pidfd exits |
| fidelity | lb-term snapshot gaps (fuzz/known/snapshot), SECURITY.md open items (attach sanitizing, clipboard policy, cmdline_of env, bash -i) |
| share | lb-server multi-client presence/scoped tokens, `lb record`/`lb replay`/`lb share` (lb-cli record.rs, share.rs) |
| orchestrate | lb-cli plan.rs (`lb plan`), worktree isolation in agent.rs, chrome agent overview (small edits) |
| access | AccessKit accessibility tree in lb-gui (new a11y/), localization (new i18n/, Korean + English) |
| durability | lb-server journal (write-ahead state log), `lb doctor`, log rotation, local crash reports |
| render | lb-gui render/ text quality (gamma, subpixel positioning, font features, P3 colour), real image cell sizes, ligatures |
| history | server-side scrollback/command index, `lb search`, `lb history` (Atuin-like over OSC 133 blocks), palette integration |

Antigravity quota may be exhausted (it ran out at about 22:50 on 2026-12-22). If agy returns 429 or a quota error, use Claude subagents instead (at most 4 at once) and don't retry agy in a loop.
Set CARGO_BUILD_JOBS=3 this round: 8 agents are building at once.

## Done means
fmt plus `clippy --workspace --all-targets -D warnings` clean and `cargo test --workspace` green (run with LADYBIRD_NO_OSASCRIPT=1), plus your own new tests. Finish with a short report: what changed, numbers, tests, what wasn't verified.
