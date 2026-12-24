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
  - shells start again as shells, and an agent that was typed into one is typed again (below);
  - agents go on with their conversation (below), and programs with a command to go on with
    (OSC 7711 `resume=`, `ladybird.resume_rule`) run that;
  - panes whose layout says `restore = "rerun"` run their command again;
  - anything else becomes a shell, with `(was running: …)` shown dimmed. Ladybird never
    re-runs an arbitrary command silently.

`ladybirdd --no-restore` starts empty and keeps the saved sessions in `state.json.old`.

### Agents and their conversations

After a restart every agent goes on with the conversation it had, and no conversation is opened in two panes:
two programs that write into the same one lose messages.

- **One Claude Code or one Codex in a folder** goes on with the newest conversation of that folder:
  `claude --continue`, `codex resume --last`.
- **Several of one kind in a folder** would all open that same one. So each goes on with its own, as far as it is
  known. Claude Code shows the title of its conversation as the title of the terminal: when no other pane has the
  same title, the pane runs `claude --resume "TITLE"`. A pane that was started with a certain conversation
  (`codex resume ID`) goes on with that one.
- **Where it is not known which one a pane had**, the agent shows its list of conversations, and the pane says which
  other panes were open in the folder. It waits for you with the reason `which conversation?`, in the window, in
  `lb attention` and in `lb agent`.
- **Gemini CLI, agy and others** have no such list on their command line. They go on when you or
  `lb agent spawn` have set how, and only while they are alone in their folder; else a new conversation starts.
- **When there is no conversation**, because nothing was said yet, the agent starts a new one.

The program is started as it was, with the options that hold for the next start too, such as `--mcp-config`,
`--add-dir` or `--sandbox`. Its first message is not sent again. A command of your own (`ladybird.resume_rule`) runs
word for word, except that the part that chooses the conversation is replaced when another pane is open in the folder.

**An agent that you typed into a shell** comes back like any other. The shell starts as always, and at its first
prompt Ladybird types the agent again, in the folder it ran in and so that it goes on with its own conversation
(`claude --verbose --resume "TITLE"`). It has the options that you typed or that an alias or a function gave it,
and the variables in front of it (`CLAUDE_CONFIG_DIR=~/work claude`). It is not typed

- when it had ended, was put aside with ctrl+z, or only gives an answer (`claude -p`, `codex exec`);
- when you type something else first;
- when a part of its line is missing, because `ladybirdd` does not keep it: what looks like a key
  (`OPENAI_API_KEY=sk-… codex`, or one among its options), and a variable whose value only the shell knew
  (`NAME=$OTHER claude`). The pane then shows the line for you to type, and says what is missing;
- without shell integration (`shell_integration = false`, or another shell than zsh, bash and fish), as nobody can tell
  when the shell is ready. The pane shows the line.

The same goes for a restarted pane, for a fork (a copy of the pane's own conversation), for layouts and for
`lb session import --run`. A fork of an agent in a shell is an agent in a pane of its own, with the variables that were
in front of it. Only a shell that is restarted by itself, while the server runs, stays a shell. To be sure that each
agent finds its own without a question, give each a folder of its own: `lb agent spawn claude --worktree`
([plans.md](plans.md)).

Only the name on the terminal's title is used to tell conversations apart; Ladybird does not read the files in which
agents keep them. `CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1` therefore means more questions.

### When something goes wrong

- **The disk is full or the folder cannot be written.** Everything keeps running from memory and saving
  is retried every 5 seconds. The activity list, `lb server status` and `lb doctor` show the error, and
  `lb kill-server` refuses to stop a server with unsaved changes unless you pass `--force`.
- **`state.json` is damaged.** It is kept as `state.json.bad`. Its copy `state.json.prev` takes over and
  the journal continues it, so normally nothing is missing.
- **`state.journal` is damaged.** Changes up to the damage are used, later ones may be missing, and the
  file is kept as `state.journal.bad`. A last record cut short by a crash is normal and not reported:
  it was never confirmed to anyone.
- **`history.db`, `shares.json` or the TLS files are damaged.** They are kept with `.bad` in the name
  and new ones are started. Clients that pinned the old certificate refuse the new one.
- **A program is gone** (uninstalled, renamed). The pane opens your default shell and says why. If that
  does not start either, the pane stays and can be restarted.

### Several versions on one home

`state.json` says which version saved it last. The state is copied to `backups/<version>/` in the Ladybird home (for
other versions than the running one: the four newest, for 14 days) when a server stops, and when a server of another version starts, before it changes anything.
Unchanged files are hard links, so a copy takes little space. An ordinary upgrade needs no action and says nothing.

- `lb` does not start its own server on a home that a newer 0.X used last. It says which one that was. To go back to the
  older version on purpose: `lb server start`.
- When an older version ran on the home in between, the newer one says so at its next start, and where both states are
  (`backups/<version>-earlier/` is its own).
- To take a copy back: stop the server (`lb server stop`), copy the contents of `backups/<version>/` over the
  Ladybird home, and delete `state.journal` if the copy has none.
- The copies follow what you remove: when a pane is closed for good or its scrollback is cleared, its saved text is
  deleted from all of them. Its name, folder and command stay in a copy as long as the copy does. Details and
  exceptions: docs/SECURITY.md, "Copies of the state". You can delete the `backups` folder at any time.

### On-disk format

`state.json` carries `"schema": 2` from v0.6.0 on. Older files have no `schema` field and read
as 0. Schema 2 adds `restore`: per-pane entries `{ rerun?, title?, layout?, path? }` (a pinned
title, and whether to re-run the command). In the journal the same entries ride inside the
meta op as `[pane, entry]` pairs. `typed` has the agents that run in shells, in the same two forms:
`{ command, vars?, lacks?, cwd? }`. All of this is additive, so older servers ignore it and
load the rest. Layout environment values are never written to `state.json` or the journal. A
re-run pane from an `init.lua` layout looks its env up again in the current config by layout
name and pane path.

## Updating while programs run

`lb server restart` lets the installed `ladybirdd` take over from the running one (macOS and Linux). Nothing in a pane
ends: shells, agents, editors and builds go on, with their scrollback, their size, what you have typed and what they
print meanwhile. For a moment nothing moves, usually for less than a tenth of a second. Windows, `lb attach`, `lb plan`
and agents on this computer keep their connection. Browsers and windows on other computers lose it and are back by
themselves after about a second; what you type into them in that second is not sent.

```
lb server restart                      # after an update, or just so
lb server restart --program FILE       # another ladybirdd
lb --server NAME server restart        # on another computer: the file that its server was started from
```

- The new program first shows in a process of its own that it can take over: it rebuilds every pane from the live state
  and answers questions about them. If it is the wrong file, crashes, hangs or is an older version, you get the reason,
  and nothing has changed.
- If it fails later, in the moment of the change itself, the old program takes over again, with all programs still running.
- A Mac may refuse to run a downloaded version until you have opened its app once and allowed it. Then you are told that
  it does not run, and nothing has changed.
- `init.lua` is read again, as after saving it, and its timers start anew. Connections that go through the server to a port
  (`tcp.forward`) end.
- The change waits for up to 20 seconds while something is going on that cannot be interrupted, such as a script with
  an open prompt. Then it says what that is.
- A server from before 2.0 cannot do this, and `lb server restart` says so. Upgrade it once as before: `lb kill-server`,
  then any `lb` command. Sessions, layouts and scrollback come back and agents get their conversations, but everything else that
  runs in a pane ends. The same goes for Windows, and for going back to an older version.

After an update of the app, the window says in its activity list that the server on this computer is still the older one.

How it works, and what happens at which fault: docs/ARCHITECTURE.md, "Replacing the server while programs run".

## Undoing a close

The GUI closes tabs, panes and sessions with `undo_s` (setting `undo_close_s`, 8 seconds; 0 turns it
off). They leave the session at once, but their programs keep running and their output is kept until the
time is up. `close.undo` (⇧⌘T, or *Undo* in the notice) puts the last one back where it was, with its
programs, scrollback, splits and ratios. When the tab or the session is gone too, they are made again.

- When the time is up the programs are ended as a normal close ends them. Quitting the GUI does not
  shorten the time.
- A closed pane cannot be typed into, read or listed meanwhile, and it ends when `ladybirdd` stops (not with
  `lb server restart`).
- Closing from the CLI (`lb close`, `lb kill-session`) is immediate.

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
`layout "dev": tabs[0].layout.children[1]: unknown key `comand` (expected one of: ...)`. At most 256 panes per layout.

## Commands

```
lb layout list                     # init.lua ("config") and saved layouts
lb layout show NAME                # the spec, as JSON
lb layout load NAME [--name S] [--run | --no-run] [--new]
lb layout save NAME [--session S] [--force]
lb layout rename NAME TO           # saved layouts only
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

### In the GUI

*Layouts…* (`layouts.open` in the palette or the Shell menu) lists them with a drawing of the tabs
and splits, and *Save session as layout…* (`layouts.save`) saves the current session. Before a layout
opens, the panel says whether commands will run and how many. *Open and run* starts them and
*Open without running* starts none, the same as `--run` and `--no-run`.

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
| `layout.load` | `{ name, session_name?, run?, new? }` | `{ session, created, source }`, plus `panes, failed, warnings` when it was created (not when the session was already open) |
| `layout.rename` | `{ name, to }` | `{ name, renamed }`; saved layouts only, never replaces another |
| `layout.delete` | `{ name }` | `{ name, deleted }` |
| `pane.close`, `tab.close`, `session.kill` | `{ …, undo_s? }` | with `undo_s` (seconds): `{ undo, undo_s }` |
| `close.undo` | `{ undo? }` | `{ session, tab, pane, panes }`; without `undo`, the last close; `not_found` when the time is up |

Errors: `bad_request` (bad name or spec), `not_found`, `conflict` (the file exists without
`force`, or the name belongs to init.lua).

## Tests

- `crates/lb-config/src/layout.rs`: parsing, error paths, limits, cwd resolution, `ladybird.layout` from init.lua.
- `crates/lb-server/tests/workspace.rs`: load (tabs, splits, ratios, cwd, env, pinned titles, `run = false`, idempotent load, `new`), save round trip (no env, secrets redacted, 0600, conflicts, version check), `restore = "rerun"` after `kill -9` and after a graceful restart, with env re-resolved and never on disk, and a `kill -9` storm during saves and loads (`LB_WS_ITERS`, default 6): every acknowledged load comes back with its layout and titles, and no layout file is ever torn.
- `crates/lb-server/src/workspace.rs`: restore entries survive a journal record and old snapshots; redaction.
- `crates/lb-server/tests/close_undo.rs`: a closed pane, tab and session come back with their process and scrollback; the time runs out; nothing can reach a closed pane. Unit tests in `src/closed.rs`.
- `crates/lb-gui/src/chrome/layouts_tests.rs`: what the picker says will run, and what its buttons send.
- `crates/lb-cli/tests/layouts.rs`: `lb layout list/show/load/save/rm` end to end, across a server restart.
- `crates/lb-server/tests/handover.rs`, `handover_state.rs`: another program takes over while programs count, type, flood and end; a hundred panes; twenty changes in a row; a crash, a hang and `kill -9` at every stage; a full disk. `handover_load.rs`: under a flood of output, with an editor and a build, on a slow disk. `handover_stored.rs`: what the first version wrote is still understood. `crates/lb-cli/tests/restart.rs`: the same through `lb`, with `lb attach`, `lb wait`, `lb plan`, `lb fleet` and `lb mcp` at work.
