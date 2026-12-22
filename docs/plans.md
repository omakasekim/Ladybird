# Plans and worktrees: many agents in parallel

Two features make Ladybird a place to run many coding agents at once:

- **Worktree isolation.** Each agent gets its own git worktree and branch. Agents never edit the
  same checkout, and `claude --continue` (and the other resume rules) resume each agent's own
  conversation after a server restart, not whichever conversation ran last in a shared
  directory.
- **Plans.** A TOML file describes a DAG of tasks: shell commands or agents with prompts. Tasks
  start in panes as their dependencies succeed, with timeouts, retries and success criteria. The
  plan survives a server restart.

Everything uses the `git` CLI, plus `gh` for pull requests when it is installed. Hooks are shell
commands given on the command line. There is no runtime.

## Worktrees

```bash
lb agent spawn claude --label fix-parser --worktree --prompt 'Fix the parser bug ...'
lb agent spawn codex  --label tests --worktree tests-v2 --base origin/main --prompt-file t.md
lb agent worktrees                       # what lb created
lb agent finish fix-parser               # report: commits ahead, uncommitted files
lb agent finish fix-parser --merge       # merge into the main checkout's branch
lb agent finish tests --pr               # push the branch (never forced), gh pr create --fill
lb agent finish tests --discard          # remove; refuses unmerged work without --force
```

`--worktree [NAME]` runs `git worktree add -b lb/NAME <root>/NAME <base>` from the repository
that holds `--cwd` (default: the current directory). It works the same from inside a linked
worktree, which resolves to the main checkout. Details:

- **Name.** The default name is the label, else the agent kind. A taken name gets `-2`, `-3`...
- **Root.** The default root is `<repo>/.ladybird/worktrees`. Change it with `--worktree-root
  DIR` or `$LADYBIRD_WORKTREE_ROOT`; a relative path resolves against the repository. A
  relative root that goes through a symlink inside the repository (a cloned repo could commit
  `.ladybird/worktrees` as one) is refused; pass an absolute root if you mean it.
- **Clean `git status`.** `/.ladybird/` is added to `.git/info/exclude`, which is never
  committed, so the main checkout's status stays clean.
- **Lineage.** The pane's lineage gets `worktree: {name, path, branch, repo, base}`. `lb tree`
  shows `⎇ lb/NAME`. A pane spawned from outside Ladybird has an empty `parent` and is a plain
  root of the tree.
- **Record.** A copy is kept in `$LADYBIRD_HOME/worktrees/`, so `finish` also works by worktree
  name after the pane is closed.
- **Rollback.** If the agent fails to start, the new worktree and branch are removed again.
- **Local only.** `--worktree` needs a local server, because git runs on this machine.

`lb agent finish TARGET` takes the pane id or label, or the worktree name. It closes the agent's
pane before it removes the directory. It only acts on worktrees lb recorded itself: a pane whose
lineage names a worktree with no record (an imported session, a hand-made `run`) is refused.

| Mode | What it does | Refuses when |
|---|---|---|
| (none) | Reports branch, target, commits ahead and uncommitted files | never |
| `--merge` | `git merge --no-ff lb/NAME` in the main checkout. It then removes the worktree and deletes the branch with `branch -d`. `--keep` keeps both | The main checkout is not on `--into`: lb never switches it. The main checkout has changes to tracked files. A merge conflict: the merge is aborted and everything is kept |
| `--pr` | `git push -u origin lb/NAME` (never `--force`), then `gh pr create --fill --head lb/NAME --base INTO`. It removes the clean worktree and keeps the branch | `gh` is not on PATH: the error prints the push command. The branch has no commits. The push is rejected |
| `--discard` | `git worktree remove`, then `git branch -d` | Uncommitted changes or commits not merged into `--into`, unless `--force` (which uses `worktree remove --force` and `branch -D`) |

`--merge`, `--pr` and `--discard` also refuse while the agent pane is `working`, unless you pass
`--force`.
Uncommitted changes block `--merge` and `--pr` unless you pass `--commit [MSG]`, which runs
`git add -A` and commits with MSG (default `lb: NAME`).

All checks run before anything changes, so a refused finish leaves the repository as it was.

## Plans

```bash
lb plan run plan.toml [--detach] [--dry-run] [--on-task CMD] [--on-done CMD]
lb plan status [ID] [--watch] [--json]
lb plan ls
lb plan cancel [ID]
lb plan resume ID [--detach]
```

```toml
name = "release"          # plan id (default: the file name); a taken id becomes release-2
max_parallel = 4          # running tasks at once (default 8, max 64)
cwd = "."                 # relative to the plan file; task cwds are relative to this
split = "tab"             # tab (default), right, left, below, above
session = "work"          # optional: the session the panes go to
close_on_success = false  # close a task's pane when it succeeds (failed panes always stay)

[[task]]
id = "build"
command = "cargo build --workspace"   # a shell line, or ["argv", "list"]
timeout = 900                          # seconds; the pane is closed and the attempt fails
retries = 1                            # extra attempts after a failure

[[task]]
id = "fix"
agent = "claude"                       # claude, codex, gemini, agy (their resume rules apply)
prompt = "Fix the failing test in parser.rs, commit, then: lb status done"
# prompt_file = "fix.md"
# bin = "/path/to/wrapper"; args = ["--model", "x"]
worktree = true                        # or a name; branch lb/<plan>-<task>
depends_on = ["build"]
env = { RUST_LOG = "debug" }

[[task]]
id = "test"
command = "cargo test --workspace 2>&1 | tail -3"
depends_on = ["build"]
success = { regex = 'test result: ok\. \d+ passed' }   # or { exit_code = [0, 3] }, { status = "done" }
```

**Running.**
- A task starts when all of its `depends_on` have succeeded. If one fails, is skipped or is
  cancelled, its dependents are `skipped`.
- Task panes are labelled `<plan id>.<task id>`, unless the task sets `label`.
- Each pane gets `LB_PLAN` and `LB_TASK` in its environment.
- If `lb plan run` is started inside a pane, that pane becomes the parent of every task pane in
  the session tree.

**Success.** If `success` is not given, a command must exit 0 and an agent must reach the
status `done`. When a task gives several criteria, all of them must hold:
- `exit_code`: the command exited with one of these codes.
- `regex`: matches the last command block (OSC 133) if there is one. Otherwise it matches the
  last `lines` lines (default 200) of screen and scrollback.
- `status`: the pane reached this status. An agent ends on `done` or `failed`; a command ends
  when it exits.

**Retries.** A failed attempt is kept in `history`, with its exit code, reason and last 20
lines. Its pane is closed and the task runs again, up to `retries` times.

**Timeout.** When a task runs longer than `timeout`, its pane is closed and the attempt fails.

**State.**
- The runner is the `lb plan run` process (`--detach` puts it in the background, with its log in
  `plans/<id>.log`).
- After every change it writes `$LADYBIRD_HOME/plans/<id>.json`. `lb plan status` only reads that
  file and needs no server.
- `cancel` drops a `<id>.cancel` file, and the runner closes the running panes. If the runner is
  gone, `cancel` closes them itself.
- Exit codes: 0 succeeded, 1 failed, 130 cancelled, 75 interrupted (resume it).

**Server restart.**
- The runner notices a new server instance (`server.info` pid/started_at) and reconnects for up
  to 120 s.
- Agent panes come back through their resume rule, keep their pane ids and are still watched.
- Command panes come back as shells, so those tasks run again. This counts as a rerun, not a
  retry.
- If the runner itself died (a reboot, `kill`), `lb plan resume ID` continues from the state file.

**Hooks.** These are shell commands passed on the command line:
- `--on-task` runs when any task ends, with `LB_PLAN LB_TASK LB_STATE LB_PANE LB_LABEL LB_EXIT
  LB_REASON LB_ATTEMPT`.
- `--on-done` runs once at the end, with `LB_PLAN LB_STATE`.

## MCP

`lb mcp` has these tools:

| Tool | Purpose | Read-only mode |
|---|---|---|
| `spawn_agent` | Takes `kind`, `prompt`, `label`, `worktree`, `base`, `cwd`, `split`, `args`, `bin` | Not available |
| `finish_agent` | Takes `target` and `mode` (report, merge, pr, discard), plus `into`, `commit`, `keep` and `force` | Not available |
| `plan_run` | Starts a plan in the background from TOML text (`plan`) or a file (`path`) and returns its id | Not available |
| `plan_status` | Returns the state of a plan, by `id` or the newest | Available |
| `plan_cancel` | Cancels a plan | Not available |

See docs/mcp.md.

## GUI

The sidebar header shows an agents overview: working, waiting, done and failed counts across
every connected server. Clicking it focuses the next waiting agent and wraps around. The row is
hidden when no agents are running.
