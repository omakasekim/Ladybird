# Ladybird campaign 9 (v0.9.0): fast, calm, everyday

Copy to docs/CAMPAIGN-9.md after 0.8.0 is released; branch work/v0.9. Rules: completeness contract, hard rules and sharing rules of CAMPAIGN-7, additions of CAMPAIGN-8 (no agy, no helpers, outside truth, tests that fail without the fix, measured before and after, licences untouched, no deleting of what is not yours).
The product goal stays the user's: a clean GUI without excess, the best functions, light and fast. A round may remove or simplify; it should not pile up settings.

| Agent | Owns | Goal |
|---|---|---|
| speed | lb-term, lb-gui render/, benches | first: `Terminal::snapshot()` with 10,000 lines went from 13 to 15 ms in 0.8.0 (lead, 7 alternating runs), win it back; measure start-up, key-to-pixel time, throughput (plain, coloured, TUI, Unicode, images), idle CPU, memory with 1, 20 and 100 panes; find the three largest costs and cut them; repeatable benchmark with stored limits so a later change that slows it fails a check; win back the 7% on coloured output in the browser |
| daily | lb-gui (chrome, palette, settings, search, copy mode), docs/DESIGN.md | walk through 25 everyday tasks offscreen (first start, split, find, copy, rename, move a pane, reopen, change font, ...), count the steps, write down what is slow, hidden or confusing, and fix the worst; search over all panes from the window; remove what nobody needs; contrast, keyboard and Korean input for each |
| reach | lb-web, share, attention | answer a waiting agent from the phone: list of panes that wait, what they ask, approve or type, with view-only shares still unable to; fleet overview in the browser; margins drawn without the 0.6 s repaint; proxy path prefix; vanished phones leave the presence list |
| core | lb-server, lb-cli, lb-remote, lb-common | stale modes of a dead program after restore (scroll region, mouse, margins); single-file merges finished by hand count as merged; clippy, long functions and duplicated code in the largest files, without behaviour change; error messages: every `lb` error says what to do next; protocol fuzzing with two versions of client and server |

After it: 0.10.0. Look at what the round reports as open, at docs/conformance.md and at real use, and plan the next one. Never 1.0.0. Stop only when the user says so.

## State and extra rules for this round

- Start: v0.8.0 (8e428f1), 2713 tests passed, 0 failed, 149/149 browser checks; fmt and clippy clean. Branch `work/v0.9`, shared tree. Agents do not commit, push, tag, change the version or touch /Applications.
- **The real `~/.ladybird` is off limits.** In 0.8 an agent ran `lb` without a home and auto-started an old server on the user's data. Every shell that runs `lb`, `ladybirdd`, `ladybird`, a test or a script first does `export LADYBIRD_HOME=$(mktemp -d /tmp/lb9.XXXXXX)`, in the same command. Check before the end that `ls -l ~/.ladybird/state.json` still says Dec 24 10:02. If it does not, stop and report it. `~/.ladybird-backup-2026-12-24` is the user's: never touch it.
- Nothing on the user's screen, no sound, no app launches, headless muted Chrome only. Stop only processes you started, by pid.
- At most 3 build jobs each (`CARGO_BUILD_JOBS=3 CARGO_INCREMENTAL=0 CARGO_NET_OFFLINE=true LADYBIRD_NO_OSASCRIPT=1 nice`). No downloads. No sub-agents.
- Keep commands short: run independent test groups at the same time in one call, measuring scripts take about a minute unless the result needs longer. No check is left out for speed.
- Another agent may be in the middle of an edit: if a file outside your row does not compile, wait and retry, do not fix it. Edits outside your row are small and are logged in docs/CONTRACT-CHANGES.md.
- Log each step in docs/agents/<name>-v9.md, user-visible changes under "Unreleased" in CHANGELOG.md.
- Final report: what works now, bugs fixed and whether the test failed without the fix, numbers before and after, verbatim passing lines, what is open or untested.

## Completeness contract (the user's, binding for every round)

- Never ship incomplete code. Every file created or modified must be 100% production-ready.
- No stubs or truncation: no `// TODO`, `/* FIXME */`, `pass`, `unimplemented!()`, `...existing code...` or truncated blocks. Write every line of logic in full.
- The only permitted placeholders, for unprovisioned infrastructure values, are `REPLACE_UUID`, `REPLACE_SERVER_IP`, `REPLACE_PUBLIC_KEY` and `REPLACE_SHORT_ID`. No invented dummy values. None should be needed here.
- No faked results: never assume that a command succeeded, never fabricate test output. If a dependency is missing, a path does not exist or an error occurs, halt and report the exact blocker instead of mocking around it.
