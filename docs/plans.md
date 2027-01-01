# Plans and worktrees: many agents in parallel

Three features make Ladybird a place to run many coding agents at once:

- **Worktree isolation.** Each agent gets its own git worktree and branch. Agents never edit the
  same checkout, and after a server restart each is back in its own conversation without a question
  ([sessions.md](sessions.md), "Agents and their conversations").
- **Plans.** A TOML file describes a DAG of tasks: shell commands or agents with prompts. Tasks
  start in panes as their dependencies succeed, with timeouts, retries and success criteria. The
  plan survives a server restart.
- **Fleets.** The same task for several agents, to pick the best result: docs/fleet.md.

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
  Agents that are started at the same moment never get the same one.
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
- **Submodules** are not checked out in a new worktree; the agent has to run
  `git submodule update --init`. In a submodule, `--worktree` makes a worktree of that submodule.
- **Bare repositories** work for spawning. There is no checkout to merge into: use `--pr`, or merge
  yourself.
- **Prompts** may begin with a dash (`--prompt=-x`, or a file) and have several lines; the agent gets
  them as one argument.
- **Git hooks.** `GIT_DIR`, `GIT_INDEX_FILE` and the like, which git sets for hooks, are ignored: lb
  works on the repository of the directory you name.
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

All checks run before anything changes, so a refused finish leaves the repository as it was. A
worktree that is on another branch or on a detached HEAD, or whose `.git` file is gone, is refused with
what to do about it; commits that are only on its HEAD count as unmerged. A merge you have under way in
the main checkout is never touched. If the worktree's directory was deleted by hand, `finish` works
from its branch.

## Review

Look at what an agent changed before you finish its worktree:

```bash
lb review                          # worktrees of this repo: +ins -del, files, commits ahead, dirty
lb review --all                    # every worktree lb recorded
lb review fix-parser               # the diff, in a pager pane to the right (inside Ladybird)
lb review fix-parser --print       # the diff on stdout (also the default outside Ladybird)
lb review fix-parser --context 20  # more unchanged lines around each change (default 3)
lb review fix-parser --file src/a.rs   # only this file (repeat for more)
lb --json review fix-parser        # {"worktree":{...},"diff":"...","truncated":false,"bytes":N}
```

The target is a pane id or label, or a worktree name, as for `finish`. The diff is taken against
`merge-base(INTO, lb/NAME)`, where INTO is `--into`, else the main checkout's branch, else the
worktree's base. It covers the commits, uncommitted changes to tracked files, and untracked files
that are not ignored (each shown as a new file). The pager is `--pager CMD`, else `delta` when it is
installed, else `less -R`. `--file` takes paths relative to the worktree and refuses ones that
leave it; they are matched literally, not as patterns. The diff stops at `--max-bytes` (8 MiB by default), cut at a line, with a
final `# lb review: diff truncated at N bytes (TOTAL bytes in all)` line.

`lb review` refuses some worktrees and changes nothing in any of them:

- It only reviews worktrees lb recorded (same rule as `finish`).
- The recorded directory must be a real directory at its canonical path, with no symlink at it or
  between the repository and it. It must be a top level of a linked worktree of the recorded repository.
- It refuses a repository whose config sets filters, fsmonitor, textconv, external diff, includes
  or similar, because these can run programs during `git diff`.
- git runs with hooks, fsmonitor, pagers and external diff turned off, and without optional locks.
- Untracked files with absolute or `..` names are skipped with a notice line. So are untracked
  files that are not regular files. lb never reads file contents itself.
- The printed diff shows control characters from files as `^[`, `^M` and so on, or U+FFFD,
  so a file cannot send escapes to your terminal. `--raw` turns this off for `git apply`.
  The JSON `diff` is the raw text: clients must escape it themselves.

### In the GUI

`review.open` (palette "Review agent worktrees", or the **Review** chip on the sidebar's Agents
row) opens a full-workspace overlay: the agent worktrees across the top, the changed files on the
left (status letter, path, `+ins −del`), the diff on the right in the terminal's own font. It runs
`lb --json review` off the UI thread; it never runs git itself.

- **Layout.** Side by side when each side has room for 70 columns of code, unified otherwise. `s`
  or the button picks one for good. The file list hides in a narrow window; `f` brings it back.
- **Changed words.** A removed line and the added line it became are matched up, and the words that
  differ get a stronger tint. Lines that have little in common are left alone.
- **Syntax colours** come from the theme's ANSI palette, moved until they read on the row they are
  on (4.5:1, or what the theme's own text has if that is less). A small built-in lexer covers Rust, C, C++, Objective-C, C#, Go, Java,
  Kotlin, Swift, Scala, Dart, Zig, Protobuf, JavaScript and TypeScript, Vue, Svelte and Astro,
  Python, Ruby, PHP, Lua, Elixir, shell, PowerShell, Dockerfile, Make, SQL, GraphQL, HCL, Nix,
  JSON, TOML, YAML, INI-like files, CSS, HTML and XML, and Markdown.
- **Long lines** are never wrapped: `‹` and `›` mark what is cut off, and `h` / `l`, the arrow keys or
  a sideways swipe move all lines together.
- **More context.** Every hunk header says how many lines are hidden above it. `x`, or a click on
  the header, fetches the file with 20, then 100, then all unchanged lines; `X` goes to all at once;
  after that `x` goes back to 3. The line you were on stays where it was. Added, deleted and binary
  files have no more to show.
- Only the lines on screen are coloured and compared, so the size of a diff does not slow scrolling.

| Key | Does |
|---|---|
| `j` / `k`, ↓ / ↑ | next / previous file |
| `n` / `p` | next / previous change (hunk), on into the neighbouring file |
| Enter | expand a long file (the first 400 lines show until then) |
| Space, PageDown / PageUp, `g` / `G` | move through the diff |
| `x` / `X` | more context / the whole file |
| `h` / `l`, ← / → | sideways along long lines |
| `s` | unified / split |
| `f` | show or hide the file list |
| `[` / `]`, Tab | previous / next worktree |
| `a` | approve: `lb agent finish NAME --merge` (`--commit` when the worktree is dirty) |
| `r` | request changes: type a message, it is typed into the agent's pane with Enter |
| `d` | discard: `lb agent finish NAME --discard --force` |
| `R`, Esc | reload, close |

Approve, request changes and discard always open a confirmation that says what will happen
(commits, files, uncommitted files lost); only Enter, `y` or its button runs it, Esc or `n`
cancels. The message has control characters removed and is one line. Very large diffs are capped
(20 000 lines per file, 200 000 in all, 10 000 characters per line) with a notice; the counts still
cover everything. Paths that are absolute or leave the worktree are flagged. Screen readers get
the file list, the changes of the selected file and the buttons (English and Korean).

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
agent = "claude"                       # claude, codex, gemini, agy or your own (their resume rules apply)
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

**Runbook tasks.** `runbook = "docs/release.md"` (with optional `vars = { version = "1.4" }`)
runs a Markdown runbook in the task pane with `lb runbook --inline`, pinned to the bytes that
were approved. An untrusted runbook is shown and confirmed when the plan starts, and refused
without a terminal. See docs/runbooks.md.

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
- One runner per plan: it holds `plans/<id>.lock`, and `resume` is refused while another one runs.
- Tasks open in the background; your focus stays where it is.
- After every change it writes `$LADYBIRD_HOME/plans/<id>.json`. `lb plan status` only reads that
  file and needs no server.
- `cancel` drops a `<id>.cancel` file, and the runner closes the running panes. If the runner is
  gone, `cancel` closes them itself.
- Exit codes: 0 succeeded, 1 failed, 130 cancelled, 75 interrupted (resume it).

**Server restart.** An update with `lb server restart` changes nothing for a plan: agents, commands and the runner go
on. When the server has ended and starts again:
- The runner notices a new server instance (`server.info` pid/started_at) and reconnects for up
  to 120 s.
- Agent panes come back through their resume rule, keep their pane ids and are still watched. Resuming
  brings the conversation back but does not go on with the task, so an agent that was cut off at work is
  not counted as done: you get a notification, and the task goes on when you tell the agent to.
- Command panes come back as shells, so those tasks run again. This counts as a rerun, not a
  retry.
- If the runner itself died (a reboot, `kill`), `lb plan resume ID` continues from the state file. A
  task that was just being started is found again, with its worktree and pane, instead of started twice.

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
| `fleet_*` | One task for several agents (docs/fleet.md) | `fleet_list`, `fleet_show`, `fleet_compare` |

See docs/mcp.md.

## GUI

The sidebar header shows an agents overview: working, waiting, done and failed counts across
every connected server. Clicking it focuses the next waiting agent and wraps around. The row is
hidden when no agents are running.
