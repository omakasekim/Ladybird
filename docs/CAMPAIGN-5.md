# Ladybird campaign 5 (v0.5.0)

The rules in docs/CAMPAIGN-3.md still apply: the hard no-screen rule, nice -n 15, CARGO_BUILD_JOBS=3, small logged edits to shared files (docs/CONTRACT-CHANGES.md), no commits, LADYBIRD_NO_OSASCRIPT=1. Log your progress in docs/agents/<name>-v5.md.

## Network (the user's wifi must stay usable)
- cargo: build with CARGO_NET_OFFLINE=true. A new dependency may be fetched once (`nice -n 15 cargo fetch` after adding it). Prefer crates already in ~/.cargo/registry. No large SDK or toolchain downloads.
- Docker: only images already present locally (`docker image ls`). Never pull or build anything that downloads. Never start Docker Desktop.
- Antigravity: at most 2 agy workers per agent, using the exact command form in CAMPAIGN-2.md, never --dangerously-skip-permissions. Claude helpers: at most 2.
- No git fetch, push or clone, no brew/npm/pip installs, and no ollama pulls.

## Ownership (v0.5.0)
| Agent | Owns |
|---|---|
| domains | native SSH domains (russh) in lb-remote, `lb ssh`, remote ladybirdd bootstrap, GUI domain picker (small edits) |
| web2 | crates/lb-web: mouse reporting, images, OSC 52 policy, mobile key toolbar, PWA, reconnect |
| review | lb-gui diff/review overlay (new review/), `lb review`, agent worktree review flow |
| localai | opt-in local-model features over an already-running ollama on localhost (`lb ask`, explain failed block), no cloud |
| bidi | lb-term + lb-gui RTL/bidi text (Arabic/Hebrew) and complex-script shaping |
| graphics2 | kitty animation and relative placements, image GC, the remaining graphics gaps from docs/graphics.md |
| runbooks | `lb runbook` (Markdown runbooks with runnable fenced blocks), recipes, docs |
| health | code health: deduplication (contrast maths, crash module), dead code, large-file splits, doc tests, docs consistency; touches files only after their owners report done, or with tiny edits |

## Disk (added after the disk filled up)
target/debug reached 101 GB. Build with CARGO_INCREMENTAL=0. Never create private target dirs. Do not keep extra copies of binaries or benchmarks in .scratch. If `df -h ~` shows less than 20 GB free, stop building and tell the lead.
