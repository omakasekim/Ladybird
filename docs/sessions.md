# Workspaces and resurrection

Ladybird keeps your sessions alive across `ladybirdd` restarts, crashes and reboots. It can also
build a whole workspace (tabs, splits, working directories, commands, environment and pane
titles) from a layout you declare in `init.lua` or save from a running session.

## What survives a restart

Every model change is written to a write-ahead journal (`state.journal`, CRC-framed and
fsynced) and compacted into `state.json` with atomic renames. A request that changed the model
is answered only after its change is on disk. Scrollback is flushed to `scrollback/<pane>.bin`
every 2 seconds, also with an atomic rename. This covers a crash, `kill -9`, power loss,
`lb kill-server` and a reboot. After a reboot the first `lb` command or the GUI starts
`ladybirdd`, and it restores:

- every session, tab and split, with their ratios, the active tab and pane, labels and the
  session tree;
- each pane's last working directory (from OSC 7; if the directory is gone, your home);
- each pane's scrollback, followed by a dim `── restored ──` line;
- each pane's process, by these rules:
  - shells start again as shells;
  - agents and programs with a resume command (OSC 7711 `resume=`, `ladybird.resume_rule`,
    or the built-in agent rules) run that command;
  - panes whose layout says `restore = "rerun"` run their command again;
  - anything else becomes a shell, with `(was running: …)` shown dimmed. Ladybird never
    re-runs an arbitrary command silently.

`ladybirdd --no-restore` starts empty and keeps the files.

### On-disk format

`state.json` carries `"schema": 2` from v0.6.0 on. Older files have no `schema` field and read
as 0. Schema 2 adds `restore`: per-pane entries `{ rerun?, title?, layout?, path? }` (a pinned
title, and whether to re-run the command). In the journal the same entries ride inside the
meta op as `[pane, entry]` pairs. Both fields are additive, so v0.5 servers ignore them and
load the rest. Layout environment values are never written to `state.json` or the journal. A
re-run pane from an `init.lua` layout looks its env up again in the current config by layout
name and pane path.

## Declaring layouts in init.lua

```lua
ladybird.layout("dev", {
  session = "dev",              -- session name (default: the layout's name)
  cwd = "~/src/app",            -- default cwd; tabs and panes may give relative ones
  env = { RUST_LOG = "debug" }, -- default env for every pane (merged: layout, tab, pane)
  tabs = {
    { title = "code", layout = {
        split = "row", ratios = { 0.6, 0.4 }, children = {
          { title = "editor", command = "nvim .", focus = true },
          { split = "column", children = {
              { label = "tests", command = { "cargo", "watch", "-x", "test" }, run = false },
              {},  -- a shell
          } },
        } } },
    { title = "server", cwd = "backend", layout = {
        command = "cargo run", restore = "rerun", env = { PORT = "8080" } } },
    { title = "agent", layout = { command = "claude", resume = { "claude", "--continue" } } },
    { title = "scratch" },        -- one shell
  },
})
```

| Key | Where | Meaning |
|---|---|---|
| `session` | layout | Session name. Default: the layout's name. |
| `cwd` | layout, tab, pane | `~` expands to your home. A relative path joins its parent's cwd. |
| `env` | layout, tab, pane | String values; pane entries override tab entries, which override layout entries. |
| `tabs` | layout | List of tabs (at least one, at most 64). |
| `title` | tab | Tab title. |
| `title` | pane | Pinned pane title: programs' OSC 0/2 titles are ignored for this pane. |
| `layout` | tab | A pane or a split. Absent: one shell. |
| `split`, `children`, `ratios` | split | `"row"` (side by side) or `"column"` (stacked); `ratios` are one positive number per child, normalised. |
| `label` | pane | Pane label for `lb send`, `lb wait` and similar. Made unique (`tests-2`) when it is taken. |
| `command` | pane | A string (plain words run directly, shell syntax through `$SHELL -lc`) or an argv list. Absent: your shell. |
| `run` | pane | Start `command` when the layout is loaded (default `true`). With `false` the pane is a shell that shows the command, dimmed. |
| `restore` | pane | `"shell"` (default) or `"rerun"`: after a restart, run `command` again. |
| `resume` | pane | How the program resumes after a restart (like OSC 7711 `resume=`). |
| `focus` | tab, pane | The active tab and pane. |

Mistakes are reported when init.lua loads, with the path, for example
`layout "dev": tabs[0].layout.children[1]: unknown key `comand``. At most 256 panes per layout.

## Commands

```
lb layout list                     # init.lua ("config") and saved layouts
lb layout show NAME                # the spec, as JSON
lb layout load NAME [--name S] [--run | --no-run] [--new]
lb layout save NAME [--session S] [--force]
lb layout rm NAME                  # saved layouts only
```

- `load` opens the layout as a new session and makes it the active session. If a session
  with that name is already open, it makes that one active and changes nothing else. `--new` always creates one, with
  labels made unique. `--run` starts every pane's command and `--no-run` starts none;
  without either flag, each pane's `run` decides.
- `save` writes the session's tabs, splits and ratios, cwds, labels, pinned titles and the
  commands of non-shell panes (their resume command when they have one) to
  `$LADYBIRD_HOME/layouts/NAME.json`. The file is mode 0600 and written atomically (temp
  file, fsync, rename), so a crash leaves the old file or the new one, never a torn one.
  Saved commands get `run = false` unless the pane was `restore = "rerun"`. Loading a saved
  layout therefore opens shells with the old commands as hints until you pass `--run`.
- A saved file never contains environment values or scrollback. A command that matches the
  history secret patterns (tokens, passwords, `--token x`, credentials in URLs, well-known key
  formats) is stored as a redacted line, marked `redacted`, and never run, even with `--run`.
- Names are 1 to 64 characters from `A-Z a-z 0-9 . _ -` and do not start with `.`. An
  init.lua layout wins over a file of the same name, and `save` refuses names that init.lua
  defines.
- Saved file format: `{ "format": "ladybird-layout", "version": 1, "name", "saved_at",
  "layout": <spec> }`. The spec has the same shape as the Lua table above. A server refuses
  files with a newer `version`.

From Lua (an action, a key binding):

```lua
ladybird.action("dev", "Open the dev workspace", function()
  ladybird.call("layout.load", { name = "dev" })
end)
ladybird.bind("cmd+shift+1", "dev")
```

## API

| Method | Params | Result |
|---|---|---|
| `layout.list` | `{}` | `{ layouts: [{ name, source: "config"\|"saved", tabs, panes, saved_at?, error?, shadows_file? }] }` |
| `layout.get` | `{ name }` | `{ name, source, spec }` |
| `layout.save` | `{ name, session?, force? }` | `{ name, path, tabs, panes, redacted }` |
| `layout.load` | `{ name, session_name?, run?, new? }` | `{ session, created, source, panes, failed, warnings }` |
| `layout.delete` | `{ name }` | `{ name, deleted }` |

Errors: `bad_request` (bad name or spec), `not_found`, `conflict` (the file exists without
`force`, or the name belongs to init.lua).

## Tests

- `crates/lb-config/src/layout.rs`: parsing, error paths, limits, cwd resolution, `ladybird.layout` from init.lua.
- `crates/lb-server/tests/workspace.rs`: load (tabs, splits, ratios, cwd, env, pinned titles, `run = false`, idempotent load, `new`), save round trip (no env, secrets redacted, 0600, conflicts, version check), `restore = "rerun"` after `kill -9` and after a graceful restart, with env re-resolved and never on disk, and a `kill -9` storm during saves and loads (`LB_WS_ITERS`, default 6): every acknowledged load comes back with its layout and titles, and no layout file is ever torn.
- `crates/lb-server/src/workspace.rs`: restore entries survive a journal record and old snapshots; redaction.
- `crates/lb-cli/tests/layouts.rs`: `lb layout list/show/load/save/rm` end to end, across a server restart.
