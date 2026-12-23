# Ladybird campaign 7 (v0.7.0): flagship tier

Six agents. The goal is depth, not a longer feature list: finish what is half there, prove it against real software, and make it feel first class. docs/AGENT-BRIEF.md and the rules below apply; where they differ, this file wins.

## Completeness contract (from the user)
- Everything you create or change is production-ready. No `TODO`, `FIXME`, `todo!()`, `unimplemented!()`, empty stub bodies, "existing code" elisions or truncated files. Write the logic in full.
- No invented dummy values. If a value for infrastructure that does not exist yet is unavoidable, the only allowed placeholders are `REPLACE_UUID`, `REPLACE_SERVER_IP`, `REPLACE_PUBLIC_KEY` and `REPLACE_SHORT_ID`. None should be needed.
- No faked results. Never assume a command worked and never write down a test result you did not see. If a dependency, path or tool is missing, stop that item and report the exact blocker. Do not mock around it.
- If an item cannot be finished properly, leave it out completely and say so. A smaller finished feature beats a larger partial one.
- Do not weaken, skip or `#[ignore]` a test to get a pass. A changed expectation needs its reason in your log.

## Hard rules
- **Screen:** never open a window, app, browser tab, OS dialog, notification or screenshot on the user's Mac. No `open`, no osascript, no keystrokes, no sound. GUI work is offscreen (wgpu headless, goldens) or inside the local container (ladybird-live:aarch64, Xvfb, `--network none`). Chrome only as described in CAMPAIGN-6.md (`--headless=new --mute-audio`, own profile in .scratch).
- **Builds:** `nice -n 15`, CARGO_BUILD_JOBS=3, CARGO_INCREMENTAL=0, CARGO_NET_OFFLINE=true, LADYBIRD_NO_OSASCRIPT=1. Shared target dir only.
- **Network:** the wifi must stay usable. No git fetch/push/clone, image pulls, installs, model pulls or SDK downloads. Prefer crates already in ~/.cargo/registry; one `nice cargo fetch` after adding a small new crate is allowed, and must be logged with the reason.
- **Disk:** if `df -h ~` shows less than 25 GB free, stop building and log it. No extra binaries, corpora or videos in .scratch.
- **Git:** no commits and no state-changing git in this repository. Test repositories live in temp dirs.
- **Processes:** stop everything you start, by pid. Never use pkill/killall by name. The user's own processes (herdr, ollama, tor, agy, Docker containers, Chrome) are off limits.
- **Privacy:** never read the user's ~/.ssh, keychains, signing folders or real ~/.ladybird. Tests use a temp HOME and LADYBIRD_HOME.
- **Helpers:** at most 2 agy workers and 2 Claude helpers per agent, and only for bounded work you then check yourself.

## Sharing one working tree
- Keep the workspace compiling. Land a change to a shared type together with all its call sites; do not leave the tree broken while you think.
- Format only the files you changed (`rustfmt --edition 2024 <files>`), never `cargo fmt` over a whole crate.
- If someone else's unfinished edit breaks your build, wait a few minutes and retry before touching it.
- Edits outside your area are small, additive and logged in docs/CONTRACT-CHANGES.md.
- Timing tests are noisy while others build. Rerun before calling something a regression, and never claim a speedup from one run.
- Re-read a shared file right before editing it. CHANGELOG.md gets one "Unreleased" section with a subsection per agent.

## Ownership
| Agent | Owns |
|---|---|
| remote | lb-remote, `lb ssh`/`connect`, the SSH parts of lb-gui |
| text | lb-gui `render/`, `review/`, monospace text in the drawing API, goldens |
| light | lb-term snapshot, cold scrollback and memory; fuzz targets for these |
| ux | lb-gui `chrome/` (except ssh_prompt.rs), settings, palette, layout picker, i18n, a11y |
| fleet | plans, worktrees, `lb fleet`, MCP for it, its GUI panel in a new `chrome/fleet.rs` |
| assurance | cross-version, fault-injection and container end-to-end tests, security review, docs-versus-reality; bug fixes anywhere, as small logged edits |

Logs: docs/agents/<name>-v7.md. Reports: only at the end.
