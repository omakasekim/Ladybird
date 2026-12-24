# Moving from herdr

`lb import herdr` makes your workspaces, tabs, splits, folders, names and agents here. herdr is only
read: nothing in it is changed or closed, so you can use both for a while.

```sh
lb import herdr --dry-run               # shows what would be made
lb import herdr                         # shows it, asks, makes it
lb import herdr --workspace api         # only this workspace (its name or its id, w1)
```

## What you get

- A workspace becomes a session, a tab a tab. Splits keep their directions and sizes, panes their
  folders and names.
- **Running programs cannot be moved.** Their panes open as shells in the same folder, and a line in the
  pane says which program ran there. Only its name is read, never its arguments: they can hold secrets.
- **Agents go on with their own conversation.** The command is typed at the prompt of the pane
  (`claude --resume …`, `codex resume …`) and waits for Enter. While the agent still works in herdr, a
  second one on the same conversation would change the same files, so end it there first.
- If herdr does not know the conversation, the command opens the last one of the folder, and where
  that could be the one of another pane, a new one. The list says so before you answer.
- Run it again at any time: what is here already is left out, a new tab is added to its session. A
  pane that you closed here counts as new. `--new` makes everything once more.

`--run` starts agents at once that have ended in herdr and work nowhere else. That is also the way to
move everything in one go:

```sh
herdr api snapshot > herdr.json         # while herdr still runs
herdr server stop                       # ends everything that runs in herdr
lb import herdr --from herdr.json --run
```

## What is called what

| herdr | Ladybird |
|---|---|
| workspace, tab, pane | session, tab, pane |
| name of a pane | label (`lb label`), and the commands take it instead of the id |
| blocked, working, done, idle | waiting, working, done or failed, idle |
| detach (`ctrl+b q`) | quit the app; the server goes on |
| `config.toml` | `init.lua` and the settings window ([config.md](config.md)) |
| `[[keys.command]]` | `ladybird.bind` and `ladybird.action` in `init.lua` |
| named session (`--session`) | a second home (`lb --home DIR`) |
| `herdr workspace create` | `lb new NAME` |
| `herdr pane split`, `herdr pane run` | `lb split`, `lb send PANE TEXT --enter` |
| `herdr pane read` | `lb capture PANE` |
| `herdr agent start`, `herdr agent wait` | `lb agent spawn`, `lb agent wait` |
| `herdr worktree create` | `lb agent spawn KIND --worktree` |
| `herdr machine add`, `--remote` | `lb connect`, `lb ssh` ([ssh.md](ssh.md)) |
| `herdr api snapshot` | `lb ls --json` |

## Keys

Ladybird has direct keys (`cmd+d` splits, `cmd+t` opens a tab; `ctrl+shift+…` on Linux). The keys of
herdr are a recipe. One line in `~/.ladybird/init.lua`, then `lb reload`:

```lua
require("recipes.herdr-keys").setup {}   -- { prefix = "ctrl+a" } changes the first key of all of them
```

All default keys of herdr are there ([the list](recipes.md#herdr-keys)) but one: `shift+g`, a new
worktree, has no counterpart on a key. Four do something close instead: `e` opens copy mode, not your
editor; `g` and `w` open the same list; `o` goes to the next agent that waits, not to the last
notification; `?` opens the list of all actions, which shows their keys.

The letter printed on the key counts, whatever input source is selected: `ctrl+b c` opens a tab with
Korean switched on as well, and the syllable you were writing is typed first. herdr does this with
`switch_ascii_input_source_in_prefix`; here it is always so, and the input source is not touched.

## What works differently

- Ladybird is an app with its own window. In another terminal `lb attach PANE` shows one pane, without tabs
  and sidebar. In a browser, also on a phone, there is the [web client](web.md).
- After a restart of the server every agent comes back by itself, also one that you started at a prompt:
  Ladybird types it there again. Claude Code and Codex go on with their own conversation
  ([sessions.md](sessions.md#agents-and-their-conversations)).
- The text of every pane survives a restart, always. In herdr that is an option.
- An update leaves your programs running: install it, then `lb server restart`. In herdr that is
  `herdr update --handoff`.
- Every command is a block with its exit code, so `lb capture PANE --last-block` gives exactly the output
  of the last one, and `lb search` looks through all panes.

## What herdr does better

- It runs inside any terminal, over SSH and in a narrow window, with everything it has.
- Its integrations tell it the state and the conversation of 18 kinds of agents, and it goes on with all of
  them by itself after a restart. Ladybird knows claude, codex, gemini and agy. When two of one kind work in the
  same folder and it is not known whose conversation is whose, it asks you.
- It opens a worktree as a workspace with one key, shows a command in a popup, plays sounds, shows a clock
  or the output of a command in the tab bar, sets the title of the window, and has plugins.
