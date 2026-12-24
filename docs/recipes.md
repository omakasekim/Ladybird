# Recipes

Recipes are small Lua modules that ship inside Ladybird. Each one turns a common workflow into
a palette action, and optionally a key, using only the public `init.lua` API and the `lb` CLI.
There is no plugin runtime: a recipe is plain Lua that you can read, copy and change.

```lua
-- ~/.ladybird/init.lua
require("recipes.agent-grid").setup { key = "cmd+shift+g" }
require("recipes.notify-on-wait").setup {}
```

Every recipe is compiled into the binary, so `require("recipes.<name>")` works with nothing else
on disk. To fork one, copy `examples/recipes/<name>.lua` to `~/.ladybird/recipes/<name>.lua`:
a file there wins over the built-in copy. `ladybird.recipes` lists the built-in names.

`examples/init.lua` is an annotated config that turns them on (all but `herdr-keys`), with keys that
leave the default keymap alone on macOS and Linux.

| Recipe | Actions (palette) | What it does |
|---|---|---|
| `agent-grid` | `agents.grid` | Starts one agent per task in a tiled tab. |
| `review-loop` | `review.run`, `review.stop` | Runs the tests in a split. On failure it sends the failing output to an agent, then reruns the tests. |
| `dev-stack` | `dev.start`, `dev.restart`, `dev.stop` | Starts the server, watch, test and log panes from the project file. |
| `project` | `project.open`, `project.forget` | Per-repo `.ladybird.lua` / `ladybird.toml`, trusted on first use. |
| `git-flow` | `git.status`, `git.diff`, `git.diff_staged`, `git.log`, `git.commit` | Runs git in a split, by key. |
| `notify-on-wait` | (none) | Sends a notification and adds an Activity entry when an agent has waited 30 s. |
| `ssh-hosts` | `ssh.connect` | Picks a host from `~/.ssh/config` and runs `lb connect ssh`. |
| `theme-schedule` | (none) | Switches between a day theme and a night theme by the clock. |
| `scratchpad` | `scratchpad.toggle` | Toggles a dropdown scratch shell. |
| `broadcast-input` | `broadcast.start`, `broadcast.send` | Types the same input into every pane of a tab. |
| `herdr-keys` | `herdr.pane.next`, `herdr.pane.prev`, `herdr.pane.rename`, `herdr.prefix` | The keys of herdr: `ctrl+b`, then a second key. |

No recipe binds a key unless you pass `key` (or `prefix`), so they never take a default binding. The
exception is `herdr-keys`, which is nothing but keys. They all start with `ctrl+b`, which no default
binding uses.
Each `setup` returns the module, and its functions can also be called from `lb do`.

## agent-grid

```lua
require("recipes.agent-grid").setup {
  agent = "claude {task}",  -- command; {task} is replaced by the shell-quoted task (else appended)
  layout = "grid",          -- grid | columns | rows
  max = 12,                 -- cap on agents per grid
  tasks_file = "TASKS.md",  -- offered when it has open items
  key = "cmd+shift+g",
}
```

The action asks for tasks, separated by `;`. If the repo has a `TASKS.md` with open items
(`- [ ] task`, `- task`, `* task`, `1. task`; checked items are skipped), it offers those
instead. The panes are labelled `agent-1`, `agent-2` and so on (`agent-1-2` when a label is
already taken), so `lb send agent-2 …`, `lb wait agent-2` and `lb capture agent-2` work. The grid
has ⌈√n⌉ equal columns, filled row by row.

From a script:

```sh
lb call action.run '{"name":"agents.grid","args":{"tasks":["fix the flaky test","update the docs"]}}'
```

## review-loop

```lua
require("recipes.review-loop").setup {
  test = "cargo test",  -- the test command
  agent = nil,          -- agent pane label; default: the one agent in the tab, else you pick
  rounds = 3,           -- test, fix, test... at most this many test runs
  rerun = true,         -- rerun the tests when the agent goes quiet
  lines = 200,          -- fallback capture size without shell integration
  key = "cmd+shift+v",
}
```

`review.run` makes a shell pane labelled `tests` below the current pane (or reuses it) and types
the test command into it. When that pane's status turns `failed`, the recipe captures the last
command block (`pane.capture {block = "last"}`, or the last `lines` lines when the shell has no
integration). It pastes the block into the agent as one bracketed paste followed by Enter. When
the agent pane turns `done` or `idle`, the tests run again. A pass, or reaching the round limit,
ends with a notification. `review.stop` ends the loop.

## Project files and dev-stack

A repo can describe its standard layout in its root, in `ladybird.toml` (data) or
`.ladybird.lua` (code). Both have the same shape. See `examples/project/`.

```toml
name = "shop"
layout = "grid"            # grid | columns | rows

[[pane]]
label = "server"
command = "npm run dev"

[[pane]]
label = "tests"
command = ["npm", "test", "--", "--watch"]   # a list runs without a shell
cwd = "web"                                   # relative to the repo root
env = { FORCE_COLOR = "1" }
```

`.ladybird.lua` returns that table, a `function(project)` that returns it, or nothing (after
calling the `ladybird` API itself). It sees `project = { root, file }` and has the full API.

The TOML reader supports a subset: strings, numbers, booleans, one-line arrays, inline tables,
`[table]` and `[[array]]` headers, and comments. Multi-line strings and dates are rejected with
`ladybird.toml:<line>: …`.

### Trust on first use

A project file comes with someone else's repo, so Ladybird never runs one you have not approved:

1. The file is read once. Its SHA-256 is compared with `$LADYBIRD_HOME/trusted.json` (mode 0600,
   keyed by canonical path).
2. If it is new or changed, `ui.pick` asks **Trust and run**, **Run once** or **Don't run**. The
   title shows the path, the first 12 hex digits of the hash and whether the file changed since
   you trusted it. Below the answers it lists what the file would do: each command, the environment
   it sets and the directories it uses, with control characters made visible. Picking one of those
   lines runs nothing and asks again.
3. *Trust and run* stores the hash of the bytes that were read, and those same bytes run (there
   is no gap between the check and the run). Any later edit asks again.

Event handlers and timers have no GUI to ask, so they never prompt: an untrusted file is only
announced, once, with a notification.

```lua
require("recipes.project").setup { auto = true, key = "cmd+shift+l" }
require("recipes.dev-stack").setup { key = "cmd+shift+u" }
```

- `project.open` lays out the repo of the current pane. If the pane is alone in its tab, it
  becomes the first slot (its command is typed into it). Otherwise the layout opens in a new tab.
- With `auto = true`, a pane that is alone in its tab, is not an agent, and enters a repo with a
  trusted project file gets the layout in place. This happens once per repo per server run.
- `project.forget` removes the repo's file from `trusted.json`.
- `dev.start` opens the stack in its own tab, titled `<name> dev`, or focuses it if it is already
  running. `dev.restart` restarts every pane and `dev.stop` closes them. With no project file,
  `setup { default = { {label=…, command=…}, … } }` is used.

The same primitives are in the API: `ladybird.trust.read(path)` returns `{path, sha256, status,
source}`, where status is `trusted`, `new` or `changed`. The others are
`ladybird.trust.allow(path, sha256)`, `ladybird.trust.forget(path)`, `ladybird.trust.list()` and
`ladybird.sha256(s)`.

## git-flow

```lua
require("recipes.git-flow").setup { prefix = "cmd+g" }
-- cmd+g s status · cmd+g d diff · cmd+g a staged diff · cmd+g l log · cmd+g c commit
```

Each action types `git -C <repo of the current pane> …` into a shell pane labelled `git` below the
current pane, creating it on first use. You see git's own output, pager included. `git.commit`
asks for the kind (staged, all tracked `-a`, or amend) and then a message. The message is
shell-quoted. An empty message cancels, except for amend, where it means `--no-edit`. Outside a
repo you get a notification. `opts.log` changes the log arguments.

## notify-on-wait

```lua
require("recipes.notify-on-wait").setup { after = 30, repeat_every = nil, agents_only = true }
```

When a pane's status turns `waiting`, a timer starts. If the same wait (same `since`) is still on
after `after` seconds, the recipe sends a `notify`. The GUI adds an
Activity entry. With `notifications = true` it also shows a desktop notification, and without a
GUI the server falls back to a quiet macOS one. Any status
change or exit cancels the timer. `repeat_every` nudges again while the wait goes on.

## ssh-hosts

```lua
require("recipes.ssh-hosts").setup { key = "cmd+shift+e", command = "lb connect ssh {host}" }
```

Lists the `Host` aliases of `~/.ssh/config` in file order. Patterns (`*`, `?`) and negations are
skipped, and `Include`s with plain paths are followed. The chosen host's command runs in a new
tab labelled `ssh-<host>`, so SSH can ask for a passphrase. The default `lb connect ssh <host>`
starts or finds `ladybirdd` there and registers it, so its sessions appear next to the local
ones. Use `command = "ssh {host}"` for a plain shell. `opts.config` reads another file.
`lb call action.run '{"name":"ssh.connect","args":{"host":"devbox"}}'` skips the picker.

## theme-schedule

```lua
require("recipes.theme-schedule").setup {
  day = "Ladybird Day", night = "Ladybird Night", day_start = 7, night_start = 19.5,
}
```

Picks the theme while init.lua loads and sets one timer that reloads the config at the next
switch, with no polling. Hours can be fractional, and a day window that wraps past midnight works.
It turns `follow_system_appearance` off, since following the system would fight the schedule.

## scratchpad

```lua
require("recipes.scratchpad").setup { key = "cmd+shift+space", height = 0.4, command = nil }
```

The first press drops a pane labelled `scratch` above the current one and focuses it. The next
press hides it: the pane you came from is zoomed, so the scratch shell keeps running with its
history, and focus returns. Press again to bring it back. If the scratch pane is in another tab,
the key jumps there.

## broadcast-input

```lua
require("recipes.broadcast-input").setup { key = "cmd+shift+i" }
ladybird.bind("cmd+alt+c", "broadcast.send", { text = "\3", enter = false })  -- ctrl+c to all
```

`broadcast.start` renames the tab to `BROADCAST · <title>` and opens a prompt that says how many
panes it reaches. Each line you enter is typed, with Enter, into every pane of the tab. An empty
line or escape ends the mode and restores the title. `broadcast.send {text, enter?}` sends once.

## herdr-keys

```lua
require("recipes.herdr-keys").setup {}                      -- ctrl+b first, as in herdr
require("recipes.herdr-keys").setup { prefix = "ctrl+a" }   -- another first key for all of them
```

Press the first key, let go, then press the second one. The first key twice sends it to the program in
the pane (only `ctrl` with a letter can be sent). The keys are those of `herdr --default-config`:

| Second key | What it does here |
|---|---|
| `c`, `n`, `p`, `1` to `9` | New tab, next, previous, tab 1 to 9 |
| `shift+t`, `shift+x` | Rename the tab, close it |
| `v`, `-` | Split to the right, split below |
| `h` `j` `k` `l`, `tab`, `shift+tab` | Focus the pane in that direction, the next, the previous one |
| `z`, `x`, `shift+p` | Zoom the pane, close it, name it |
| `r` | Resize with `h` `j` `k` `l` or the arrows, `escape` ends it |
| `e` | Copy mode |
| `w`, `g` | Go to a session, tab or pane |
| `shift+n`, `shift+w`, `shift+d` | New session, rename it, close it |
| `o` | The next agent that waits for you |
| `b`, `s`, `?`, `shift+r` | Sidebar, settings, all actions with their keys, reload the config |
| `q` | Quit; the sessions keep running |

`ladybird.unbind("ctrl+b q")` after the line takes one of them away, and `ladybird.bind` changes it.
More about moving: [moving-from-herdr.md](moving-from-herdr.md).

## Timers and reload

Recipes use four API additions that any config can use:

| Function | |
|---|---|
| `ladybird.after(seconds, fn) -> id` | Runs `fn` once, later. |
| `ladybird.every(seconds, fn) -> id` | Runs `fn` repeatedly. It is rescheduled after each run, so runs never pile up. |
| `ladybird.cancel(id) -> bool` | Stops a timer. |
| `ladybird.reload()` | Re-reads init.lua after the current callback returns. It is refused while init.lua is loading. |

Timers run on the Lua thread with the same 30 s watchdog as actions. Errors are reported like
handler errors. Delays are clamped to the range 10 ms to 30 days, and there are at most 1024 timers.
A reload drops every timer of the old config.

## Writing your own

A recipe is a module that returns a table with `setup(opts)`. Conventions the built-in ones
follow:

- Register actions with `ladybird.action`. Bind keys only when the user passes them.
- Guard `ladybird.on` with a module-level flag, so calling `setup` twice does not add a second
  handler.
- Prompts (`ui.pick`, `ui.input`) only work in actions started from a GUI. In handlers and
  timers they return nil, so treat nil as "cancel".
- Address panes by label (`ladybird.send("tests", …)`). Labels are unique per server, and
  `recipes.util` has `unique_label`, `tile`, `tab_of`, `repo_root` and `q` (shell quoting).

The tests in `crates/lb-config/src/recipe_tests.rs` run every recipe against an in-memory
server (no PTYs, agents or network). Use them as a template for yours.
