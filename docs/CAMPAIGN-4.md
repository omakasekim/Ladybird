# Ladybird campaign 4 (v0.4.0)

All rules in ~/Documents/Ladybird/docs/CAMPAIGN-3.md still apply: the hard no-screen rule, nice -n 15, CARGO_BUILD_JOBS=3, small logged edits to shared files, no commits. This file adds to and overrides them.

## Start gate (mandatory)
Release 0.3.0 is being committed right now. Until the gate opens, do NOT edit, build, test or write anything inside ~/Documents/Ladybird. Read-only planning is fine (cat, grep, reading docs and code).
The gate opens when ALL of these hold:
- `git -C ~/Documents/Ladybird ls-remote origin refs/tags/v0.3.0` prints a line;
- `git -C ~/Documents/Ladybird status --porcelain` is empty;
- `pgrep -f bundle-macos.sh` prints nothing.

Poll with a foreground Bash loop (sleep 60, timeout up to 10 min per call). Repeat as needed, and give up after 3 hours.
Once open, copy this file to docs/CAMPAIGN-4.md if it isn't already there; if another agent copied it first, leave it. Log progress in docs/agents/<name>-v4.md.

## Ownership (v0.4.0)
| Agent | Owns |
|---|---|
| web | new crate lb-web (WASM browser client), lb-server static-asset route for /app, docs/web.md |
| blocks | lb-gui command-block UI: new term/blocks_ui.rs and chrome overlays for blocks |
| keyboard | lb-gui new term/copymode.rs and term/hints.rs, input bindings, lb-config binding defaults |
| linux-live | packaging/linux/live/ container harness that runs the real GUI under Xvfb + llvmpipe; fixes for what it finds |
| footprint | protocol per-pane flow control (lb-proto, additive), memory (scrollback compression in lb-term), startup work, binary size |
| conformance | tests/conformance/: esctest2/vttest-style suites run headless against lb-term; lb-term fixes |
| dx | man pages, shell completions, `lb init`, theme import (iTerm2/Ghostty/kitty/Alacritty), a local Homebrew formula file (do not publish) |
| redteam | adversarial review and fuzzing of everything added in 0.3.0/0.4.0; fixes plus docs/SECURITY.md |

Docker: use it only if the daemon is already running (`docker info` succeeds). Never start Docker Desktop: it opens a window. If `colima` is installed you may start it headless (`colima start --headless`, nice). Otherwise skip the container work and report.
Antigravity: up to 4 agy workers each, with the exact command form from CAMPAIGN-2.md; never add --dangerously-skip-permissions. On a quota error, use Claude subagents instead (at most 3).
