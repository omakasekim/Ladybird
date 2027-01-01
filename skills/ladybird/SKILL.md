---
name: ladybird
description: Control Ladybird terminal multiplexer panes, run commands, capture output, report status, and orchestrate other coding agents via the lb CLI or its MCP server (lb mcp), including spawning agents, answering their permission prompts and forking sessions. Use when running inside Ladybird (LADYBIRD_PANE is set) or when the user asks to use Ladybird panes or orchestrate agents in Ladybird.
---

# Ladybird (`lb`)

Ladybird is a terminal multiplexer where `ladybirdd` owns every terminal and `lb` controls it over a Unix socket (or `--server URL` with `--token TOKEN`, env `LADYBIRD_SERVER` / `LADYBIRD_TOKEN`). Data lives in `--home DIR` (default `$LADYBIRD_HOME` or `~/.ladybird`). `lb` auto-starts a local server when needed.

Global flags (valid on every subcommand): `--json`, `--server <URL>`, `--token <TOKEN>`, `--home <DIR>`.

## Detect

- Inside a Ladybird pane: `LADYBIRD_PANE` is set to your pane id (for example `p3`). Commands that accept an optional target (`wait`, `capture`, `blocks`, `diff`, `status`, `notify`, `close`, `zoom`, `restart`, `fork`, `attach`, `split`) default to `$LADYBIRD_PANE`.
- Inspect all sessions, tabs, panes, labels, and statuses:

```bash
lb ls
lb ls --json
```

In `lb ls --json`, `.panes` is a map keyed by pane id (`{ "p1": { ... }, ... }`), so jq filters iterate with `.panes[]`.

## Core Loop

Run a command in a new tab or split (prints `<pane-id>` or `<pane-id> <label>`):

```bash
lb run --label NAME --split right -- cargo test
lb run --label NAME --split below --cwd /path/to/repo --env KEY=VALUE -- make check
lb run --label NAME --split tab -- 'pytest -q'
```

- `-l, --label <LABEL>`: unique name per server (targets accept pane id or label).
- `-s, --split <right|left|below|above|tab>`: split active pane, or open a tab.
- `--cwd <DIR>`, `--session <SESSION>`, `-e, --env <KEY=VALUE>` (repeatable).
- `-w, --wait`: wait immediately and exit with the command's exit code.
- After `--`: one argument runs through the shell; multiple arguments are exec'd directly.

Wait for completion (resolves when the process exits or status becomes `done`/`failed`):

```bash
lb wait NAME
lb wait NAME --timeout 120   # exits 124 on timeout; otherwise command's exit code
```

Capture output:

```bash
lb capture NAME              # visible screen (plain text)
lb capture NAME -b           # include scrollback (--scrollback)
lb capture NAME -n 80        # last N lines (--lines)
lb capture NAME --last-block # last command's output (OSC 133 shell integration)
lb capture NAME --block ID   # specific block (conflicts with --last-block)
```

List command blocks and extract unified diffs:

```bash
lb blocks NAME               # all recorded blocks (-n N / --last N for last N)
lb diff NAME                 # shell pane: last command output if it looks like a unified diff
```

Send input (`TEXT` of `-` reads raw bytes from stdin):

```bash
lb send NAME 'make test\n'   # interprets \n \r \t \e \a \b \0 \\ \xNN \uXXXX
lb send NAME 'prompt text' --enter  # appends carriage return (\r)
lb send NAME --raw '\n'      # sends bytes literally without unescaping
lb send NAME '\x03'          # Ctrl+C
```

## Report Your Own Status

Update your pane status with `lb status` (target defaults to `$LADYBIRD_PANE`):

```bash
lb status working --reason "running unit tests"
lb status waiting --reason "need schema decision"
lb status done --reason "all checks passed"
lb status failed --reason "2 tests failed"
```

Valid states: `idle`, `working`, `waiting`, `done`, `failed`. Short flag: `-r`. To target another pane: `lb status NAME STATE -r "..."`.

Alternatively, print OSC 7711 directly (terminated by BEL `\007` or ST `\033\\`):

```bash
printf '\033]7711;status=working;reason=running tests\007'
printf '\033]7711;resume=claude --continue\007'
printf '\033]7711;label=my-worker\007'
```

Ladybird also reads OSC 7501, the Program Status Protocol, which works in other terminals too (docs/attention.md, "What a program says about itself").

Supported keys of OSC 7711: `status=`, `reason=`, `resume=` (shell-quoted command used to respawn after server restart), and `label=`. Unknown keys are ignored. `resume=` is accepted only when it names the program running in the pane, so an agent can set its own but a `printf` from a shell prompt is ignored; `lb agent spawn` sets it for you.

## MCP (if your client has the `ladybird` MCP server)

`lb mcp` exposes the same control as tools: `list_panes`, `run` (with `wait: true` for output), `wait` (optionally `states: ["waiting","done","failed"]`), `capture`, `send`, `set_status`, `notify`, `fork_pane`, `session_tree`, `pending_prompts`, `attention`, `ack_attention`, `search_history`, `search_scrollback`, plus `spawn_agent` (with `worktree: true`), `finish_agent`, `plan_run`, `plan_status`, `plan_cancel`. Prefer the tools when they are available; `set_status`/`notify`/`fork_pane` default to your own pane. Setup for Claude Code, Codex, Gemini CLI and agy: docs/mcp.md (`claude mcp add --scope user ladybird -- lb mcp`).

## Orchestrating Another Agent

1. Spawn the agent (`claude`, `codex`, `gemini` or `agy`) in a labelled pane with its first prompt. `lb agent spawn` sets the right resume rule (so it comes back after a server restart) and records your pane as its parent in the session tree:

```bash
lb agent spawn claude --label worker-1 --split right --cwd "${PWD}" \
  --prompt 'Fix the bug in parser.rs. When finished run: lb status done --reason "<summary>"'
lb agent spawn codex --label worker-2 --prompt-file task.md -- --model o4-mini   # extra args after --
```

(`lb run --label worker-1 -- claude` plus `lb send worker-1 '...' --enter` also works.)

2. Monitor:

```bash
lb agent ls                                   # agents with state, age, reason
lb agent wait worker-1 --state waiting,done,failed --timeout 1800   # exit 124 on timeout
lb agent watch --on-waiting 'lb notify "$LB_LABEL needs you" "$LB_REASON"'   # hooks per state change
lb events --kind pane.status                  # raw JSON events
```

3. Permission prompts: an agent asking for approval shows up as `waiting`.

```bash
lb agent pending            # each waiting agent with the prompt text from its screen
lb agent answer worker-1 1  # SENDS KEYSTROKES: "1" picks the first option; "y" for [y/n]
```

`answer` refuses unless the pane is `waiting` (`--force` overrides); `--enter` adds enter. Only approve what you have read in `pending`, and only for agents you started or the user asked you to manage.

`lb events` prints JSON lines; pass `-k, --kind <KIND>` (repeatable) and optionally `--session <SESSION>`.

4. Read results when finished. Command blocks (`--last-block`, `lb diff`) come from shell integration, so they exist for interactive shell panes, not for `lb run -- COMMAND` panes or inside a full-screen agent TUI. For agents, read the screen or ask the agent to leave its result somewhere:

```bash
lb capture worker-1 -n 60                       # what the agent shows now
lb run --wait --label diff-1 -- git --no-pager diff   # a command pane: its whole output is the diff
lb capture diff-1 -b                            # -b: with scrollback, not only the screen
```

5. Hand-off workflow:
   - Tell the worker how to report back: "when finished run `lb status done --reason '<summary>'`; if you need a human, run `lb status waiting --reason '...'` and `lb notify '<title>' '<body>'`". Panes inherit `LADYBIRD_PANE`, so the worker's `lb` calls target its own pane.
   - Agents that do not speak the protocol still get heuristic status (working while output flows, waiting on permission prompts, done when quiet).
   - Coordinator: `lb wait NAME --timeout N` (returns when the pane is done or failed, or its process exits), then `lb capture NAME -n N`, `lb run --wait --label L -- git --no-pager diff` plus `lb capture L -b`, review, and `lb close NAME` for panes it spawned.
   - `lb wait` returns immediately if the pane is already done. Send the prompt first, then wait; if in doubt, check `lb ls --json` for `.status.state == "working"` before waiting.

## Parallel Agents: Worktrees and Plans

Give every parallel agent its own git worktree. Then agents never edit the same checkout, and after a server restart each one is back in its own conversation without asking the user which one that is:

```bash
lb agent spawn claude --label fix-a --worktree --prompt 'Fix A. Commit, then: lb status done --reason "<summary>"'
lb agent spawn codex  --label fix-b --worktree --prompt-file b.md      # branch lb/fix-b, dir <repo>/.ladybird/worktrees/fix-b
lb agent wait fix-a --state done,failed --timeout 1800
lb agent finish fix-a              # report: commits ahead, uncommitted files
lb agent finish fix-a --merge      # merge into the main checkout's branch (never switches it; aborts on conflict)
lb agent finish fix-b --pr         # push (never forced) + gh pr create; needs gh
lb agent finish fix-b --discard    # refuses unmerged work unless --force
lb agent worktrees                 # what lb created
lb review fix-a                    # its diff vs the merge base (commits + uncommitted + untracked); no target: stats of all; --json for agents
# GUI: palette "Review agent worktrees" (or the sidebar Agents row's Review chip): files, diff, approve/request changes/discard, each confirmed
```

`--commit [MSG]` commits leftover changes before `--merge`/`--pr`. `--into BRANCH` picks the target branch.

For a whole pipeline, write a plan (docs/plans.md). Tasks run in panes as their dependencies succeed:

```toml
name = "feature"
[[task]]
id = "impl"
agent = "claude"
prompt = "Implement X, commit, then run: lb status done"
worktree = true
timeout = 3600
[[task]]
id = "test"
command = "cargo test 2>&1 | tail -3"
depends_on = ["impl"]
retries = 1
success = { regex = 'test result: ok' }   # or { exit_code = [0] } / { status = "done" }
```

```bash
lb plan run feature.toml --detach      # prints the plan id
lb plan status feature --watch         # live table; --json for scripts
lb plan cancel feature
lb plan resume feature                 # after the runner died; server restarts are handled live
```

## Session Tree and Session Files

```bash
lb branch [PANE] --label try-cache   # fork: same cwd, claude and codex with a copy of the conversation; records parent + fork block
lb tree                              # fork tree per session (--json for machine use)
lb session export main -o main.lbsession     # layout, commands, cwd, labels, lineage, scrollback; JSON + zstd, mode 0600
lb session import main.lbsession --name copy  # commands do NOT run unless --run; scrollback is sanitized
```

Use `lb branch` to try alternatives side by side (one branch per approach), then compare their output with `lb capture`.

Other useful pane commands: `lb label TARGET [LABEL]`, `lb fork [TARGET] [-d DIRECTION]`, `lb restart [TARGET]`, `lb close [TARGET]`, `lb focus TARGET`, `lb zoom [TARGET]`, `lb open [FILE] [--browser]`.

## Safety

- Do not send input to panes you did not create unless the user explicitly asks. `lb send`, `lb agent answer` and the MCP `send`/`run` tools all type into real terminals.
- Never import a session file with `--run` unless the user trusts where it came from.
- Never run `lb kill-server` or `lb server stop` unless asked.
- Labels are unique per server; pick distinct labels and check `lb ls --json` before reusing a name.
- Always prefer `--json` when scripting or parsing output.
- Do not target the real `~/.ladybird` during tests; set `--home` or `LADYBIRD_HOME` to a temp directory.

## Worked Example

```bash
#!/usr/bin/env bash
set -euo pipefail
repo="${PWD}"
brief='When finished, run: lb status done --reason "<one-line summary>". If blocked, run: lb status waiting --reason "<why>" and lb notify "Blocked" "<why>".'

# Two agents in labelled splits, each in its own git worktree (branches lb/worker-a, lb/worker-b).
lb agent spawn claude --label worker-a --split right --cwd "${repo}" --worktree \
  --prompt "Fix the parser edge case in src/parse.rs. Commit your work. ${brief}"
lb agent spawn codex --label worker-b --split below --cwd "${repo}" --worktree \
  --prompt "Add regression tests for the parser. Commit your work. ${brief}"

rc=0
for w in worker-a worker-b; do
  lb wait "${w}" --timeout 1800 || rc=$?
done

# Review each branch, then merge it home (or --pr / --discard).
for w in worker-a worker-b; do
  lb agent finish "${w}"                       # commits ahead, uncommitted files
  git -C "${repo}" log --oneline "main..lb/${w}"
  lb agent finish "${w}" --merge --commit || echo "${w}: not merged (see message)"
done

[ "${rc}" -eq 0 ] || lb notify "Workers finished with errors" "exit ${rc}"
```
