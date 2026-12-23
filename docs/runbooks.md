# Runbooks: Markdown you can run

`lb runbook FILE.md` turns a Markdown file into a checklist you can run. Each fenced code block
tagged `sh`, `bash`, `zsh` or `console` is a step. The steps run one at a time in a dedicated
pane, and the run stops at the first failure. Each step's exit code and duration go to a sidecar
file, so you can fix the problem and resume where the run stopped.

```console
$ lb runbook docs/release.md --dry-run      # list the steps and the variables they need
$ lb runbook docs/release.md                # run them in the runbook-release pane
$ lb runbook status                         # results of the last run
$ lb runbook docs/release.md --resume       # continue at the first step that is not ok
```

See `examples/runbooks/` for a release checklist and an onboarding runbook.

## Steps

````markdown
## Build

```bash {name=build cwd=api env=FOO=1 timeout=10m expect_exit=0 confirm}
cargo build --release
```
````

- **Tags.** `sh` (also `shell`), `bash`, `zsh` and `console` (also `shell-session`) blocks are
  steps. All other blocks are documentation, and so are empty blocks.
- **Console blocks.** Only the lines that start with `$ ` run. A line that ends with `\`
  continues on the next line, and a `> ` prompt there is removed. The other lines are
  example output. A console block with no `$ ` line is not a step.
- **Interpreter.** A `bash` step runs in bash, a `zsh` step in zsh and an `sh` step in sh. A
  `console` step runs in the pane's shell if that is bash or zsh, and in sh otherwise.
- **Errors stop a step.** Each step runs as `<shell> -e <script>`, so the step stops at its
  first failing command, as it would in CI.
- **Names.** A step's name comes from `name=`. Without one, it is a slug of the nearest heading
  above the block (`## Build it` → `build-it`, `## 빌드` → `빌드`), with `-2`, `-3` for
  repeats, or `step-N` when there is no heading. `--from` takes a name or a 1-based number.
- **Fences.** Fences follow CommonMark: backticks or tildes, three or more, and a fence closes
  only with the same character and at least the same length. A `sh` block shown inside a
  ```` ````markdown ```` example is therefore content, not a step. Fences indented under a list
  item work, as do CRLF line endings and a UTF-8 BOM.

### Attributes

Attributes go in braces after the tag: `` ```sh {…} ``. The forms `` ```sh{…} `` and the
pandoc form `` ```{.sh #name …} `` are also accepted. Values may be quoted (`env="MSG=a b"`).

| Attribute | Meaning |
|---|---|
| `name=build` (or `#build`) | Step name, unique within the runbook, not a number |
| `cwd=api` | Working directory, relative to the runbook's directory (`~/…` is the home directory). The default is the runbook's directory |
| `env=FOO=1` | Exported for this step. Repeat it for more variables |
| `timeout=10m` | `90`, `30s`, `10m`, `1h30m`. When the time is up, the pane gets ctrl+c and the step fails |
| `expect_exit=0` | Exit codes that count as success, for example `expect_exit=0,1` |
| `confirm` | Ask before this step: Enter runs it, `s` skips it, `q` stops the run |
| `skip` | List the step but never run it |

An unknown attribute is an error that names its line, so a typo like `tiemout` never goes
unnoticed.

Steps do not share shell state: each one is a fresh process that starts in its `cwd`, like CI
steps. Use `cwd=`, `env=` and variables to pass values between steps, not `cd` or `export` in an
earlier step.

## Variables

`{{name}}` anywhere in a step's script, `cwd=` or `env=` value is a variable:

```sh {name=tag}
git tag -a "v{{version}}" -m "Release {{version}}"
```

- **Values.** A value can be given with `--var version=1.2` (repeatable). Any value that is
  still missing is asked for at the terminal, once per run. Without a terminal, the run is
  refused before any step starts, and the error lists the missing names.
- **Secrets.** A variable whose name contains `secret`, `token` or `password` is asked for
  without echo. Its value is never written to the sidecar. The header the pane prints before
  each step shows the script with the placeholders, not the values.
- **Resume.** `--from` and `--resume` reuse the values of the last run for non-secret
  variables. Secret values are asked for again.
- **Literal braces.** Write `\{{` for a literal `{{`. GitHub Actions expressions (`${{ … }}`) are
  left alone.

A substituted value goes into the step script as-is: it is shell code, just like the rest of the
runbook. The step script is a 0600 file in `$LADYBIRD_HOME/runbooks/steps/` (a 0700 directory),
and it deletes itself before the step's first command runs.

## Running

| Flag | |
|---|---|
| `--dry-run` | Print the steps with their attributes, and the variables, then exit. No trust is needed, and nothing runs |
| `--from STEP` | Start at this step. Earlier results are kept from the last run if the runbook has the same steps; otherwise they are marked `skipped` |
| `--resume` | Start at the first step that is not `ok` (or `skipped`) in the last run |
| `--keep-going` | Run the remaining steps after a failure. The run still ends as `failed` |
| `--step` | Ask before every step (Enter runs it, `s` skips it, `q` stops) |
| `--var NAME=VALUE` | A variable value |
| `--shell SHELL` | The pane's shell, and the shell for `console` blocks (default `$SHELL`) |
| `--label LABEL` | The pane label (default `runbook-<file name>`). A live pane with this label is reused |
| `--inline` | Run the steps as child processes of `lb`, with no pane (see below) |

**Pane mode** is the default. The runbook gets a shell pane labelled `runbook-<name>`, in a split
below the current pane when you run it inside Ladybird, and in a new tab otherwise. A later run
of the same file reuses that pane. For each step the runner types ` <shell> -e <script>` into
the pane, and then waits for that command's OSC 133 block to end. The leading space keeps the
command out of `lb history`. So you watch every step, with its output, in a real terminal. When
the run is done, the pane stays open for you to inspect.

The pane needs shell integration, which Ladybird injects into zsh, bash and fish. If the pane
shows no OSC 133 blocks within 20 seconds, the run stops and suggests `--inline`. Pane mode
needs a local server, because the step scripts are files on this machine.

**Inline mode** (`--inline`) runs each step as a child process, with the terminal as its stdio.
It has no OSC 133 and no pane. `lb plan` uses it, and you can use it in CI.

ctrl+c (or SIGTERM) on `lb runbook` interrupts the running step: in pane mode the pane gets
ctrl+c. The run then ends as `cancelled`.

**Exit codes:** 0 when every step that should run is ok, 1 when a step failed (including
results kept from an earlier run), 3 when the runbook is not trusted, and 130 when the run was
cancelled.

## Results: the sidecar

After every change, the runner writes `release.runbook.json` next to `release.md`. If that
directory is read-only, it writes `$LADYBIRD_HOME/runbooks/<hash>.runbook.json` instead. Add
`*.runbook.json` to `.gitignore` if you keep runbooks in a repo.

```json
{ "version": 1, "file": "/repo/docs/release.md", "sha256": "…", "title": "Release checklist",
  "state": "failed", "mode": "pane", "pane": "p12", "started_at": 1797968610.7,
  "vars": { "version": "1.4.0" },
  "steps": [ { "index": 1, "name": "clean-tree", "line": 12, "state": "ok", "exit_code": 0,
               "duration_ms": 41 },
             { "index": 2, "name": "lint", "line": 19, "state": "failed", "exit_code": 1,
               "duration_ms": 8120, "reason": "expected exit 0" } ] }
```

A step's state is `pending`, `running`, `ok`, `failed` or `skipped`, and the run's state is
`running`, `succeeded`, `failed` or `cancelled`. `lb runbook status [FILE]` prints the sidecar.
It needs no server, and it notices when the runner of a `running` sidecar is gone. Without
`FILE`, it shows the most recent runbook. `lb runbook ls` lists recent runbooks.

## Trust

A runbook that comes with a repo is someone else's code. It goes through the same
trust-on-first-use store as `.ladybird.lua` and `ladybird.toml` (`$LADYBIRD_HOME/trusted.json`,
keyed by canonical path and SHA-256; see docs/recipes.md). Every runbook goes through it, wherever
it is.

- **Trusted.** A runbook whose hash matches the stored one runs.
- **New or changed.** Before a new or changed runbook runs, `lb runbook` prints every step's
  commands, with their attributes and line numbers. Then it asks: **[t]rust and run**, **run
  [o]nce** or **don't run**. The bytes that were shown are the bytes that run.
- **No terminal.** Without a terminal, nothing is asked and nothing runs. The commands are
  printed and the exit code is 3. Piping `yes` into the command does not help, because the
  prompt needs a terminal on stdin.
- **Trusting ahead.** `lb runbook trust FILE` shows the commands and asks. Add `--yes` in
  scripts, after you have read the file. `lb runbook forget FILE` removes the trust again.
- **Edits.** Any edit to the file changes its hash, so the next run asks again.

## Plans

A plan task can be a runbook (see docs/plans.md):

```toml
[[task]]
id = "release"
runbook = "docs/release.md"     # relative to the plan file
vars = { version = "1.4.0" }    # --var for each
depends_on = ["build"]
```

- **Trust.** `lb plan run` checks every runbook task before the plan starts. An untrusted one is
  shown and confirmed at the terminal, and without a terminal (`--detach` from a script, or the
  MCP `plan_run` tool) the plan is refused.
- **Pinning.** The task runs `lb runbook --inline --expect-sha256 <hash>` in its pane. That pins
  the approved bytes: if the file is edited after the plan was approved, the task fails instead
  of running the new content.
- **Success.** Success is the exit code (0), as for any command task. The runbook's own sidecar
  records the steps.
- **Variables.** A variable that `vars` does not give is asked for in the task's pane, which is
  a terminal.

## GUI

**Run runbook…** in the command palette (`runbook.open`) lists the Markdown files with runnable
steps in the current pane's directory and in its `runbooks/` and `docs/runbooks/`
subdirectories. The one you pick runs with `lb runbook --step` in a split below, labelled `runbook-runner`; the steps run in its `runbook-<name>` pane. A side panel
lists the steps with their state (pending, running, ok, failed), read from the sidecar. Enter in
the panel runs the next step, and Escape closes the panel. The trust prompt appears in the split
itself.
