# lb-config: Ladybird's Lua config

`$LADYBIRD_HOME/init.lua` (default `~/.ladybird/init.lua`) is optional. Without it, Ladybird uses the defaults below. Run `config.reload` (palette: "Reload config") to apply edits. Errors are shown with the file and line, for example `init.lua:12: unknown key "banana"`. A broken file never takes the server down; the previous config stays active.

The Lua is Lua 5.4, compiled into Ladybird, so you don't need to install it.

## API

```lua
local lb = ladybird

lb.set { theme = "Tokyo Night", font = { family = "JetBrains Mono", size = 14 },
         scrollback_lines = 50000, open_handler = "zed {file}:{line}:{col}" }

lb.bind("cmd+d", "split.right")                  -- built-in action
lb.bind("ctrl+a r", "mode.enter", { name = "resize" })   -- key sequence
lb.bind("cmd+e", function(ctx) lb.send(ctx.pane, "make\n") end)  -- inline action
lb.unbind("cmd+k")

lb.mode("resize", { { "h", "pane.resize.left" }, { "escape", "mode.exit" } })

lb.action("deploy", "Run deploy in a split", function(ctx, args)
  local env = lb.ui.pick { title = "Environment", items = { "staging", "production" } }
  if env then lb.run { command = "make deploy ENV=" .. env, split = "below", label = "deploy" } end
end)

lb.on("pane.status", function(ev)
  if ev.status.state == "failed" then lb.notify { title = "Failed", body = ev.pane } end
end)

lb.resume_rule("claude", { "claude", "--continue" })
```

| Function | What it does |
|---|---|
| `set{...}` | `theme`, `font = {family, size}`, and any setting (see below). Unknown keys are kept for the GUI. |
| `bind(keys, action, args?)` | `action` is a built-in name, a Lua action name, or a function. A later `bind` of the same keys replaces the earlier one. |
| `unbind(keys)` | Removes a binding, including a default one. |
| `mode(name, {{keys, action, args?}, ...})` | A key mode. `mode.enter {name}` enters it and `mode.exit` leaves it. |
| `action(name, desc, fn(ctx, args))` | A palette action. `ctx` has `session`, `tab` and `pane` (ids) plus `args`. |
| `on(event, fn(ev))` | Server events: `pane.status`, `pane.exited`, `pane.title`, `pane.cwd`, `pane.bell`, `notify`, `state.changed`, … or `"*"` for all of them. |
| `run{command, label?, cwd?, split?, env?, session?}` | Starts a command in a new tab or split and returns `{pane}`. A plain string is also accepted. |
| `send(target, text)` | Types text into a pane. The target is a pane id or label. |
| `capture(target, {scrollback?, lines?, block?})` | Returns the pane's text. |
| `notify{title, body, target?}` | Sends a desktop notification. |
| `ui.pick{title, items, timeout?}` | Shows a picker in the GUI that ran the action. Returns the chosen item, or nil if cancelled. |
| `ui.input{title, placeholder?, timeout?}` | Shows a text prompt. Returns the string, or nil. |
| `resume_rule(program, argv)` | Sets how to restart `program` after a restore. |
| `state()` | Returns the full `state.get` result. |
| `call(method, params)` | Calls any server method (see `lb api`). |
| `platform`, `home`, `version` | Read-only values. |

`require("name")` loads `name.lua`, `name/init.lua` or `lua/name.lua` from the Ladybird home folder.

## Keys

Keys are written as modifiers joined with `+`, then the key. The modifiers are `cmd ctrl alt shift`, and they accept these aliases: `super command`, `control`, `option opt meta`. A sequence is several chords separated by spaces, such as `"ctrl+a r"`.

The key names are:
- letters, digits and punctuation;
- `enter tab space backspace escape delete insert home end pageup pagedown up down left right`;
- `f1`–`f24` and `plus`.

Keys are case-insensitive and stored in normal form, for example `cmd+shift+d`.

## Defaults

The default keymap is cmd-based on macOS and ctrl+shift-based on Linux, so plain ctrl+letter keys stay with the shell. Every built-in action has a default key; see `src/defaults.rs`. The table lists the macOS keys:

| Keys | Action |
|---|---|
| cmd+d, cmd+shift+d | split right / below |
| cmd+w, cmd+shift+w | close pane / tab |
| cmd+shift+enter | zoom pane |
| cmd+alt+arrows, cmd+ctrl+arrows | focus / resize pane |
| cmd+r | resize mode (arrows or hjkl, escape to leave) |
| cmd+t, cmd+1…9, ctrl+tab | new tab, go to tab, next tab |
| cmd+p, cmd+o, cmd+j, cmd+b, cmd+, | palette, sessions, activity, sidebar, settings |
| cmd+f, cmd+up/down, cmd+shift+o | search, previous/next command, copy command output |
| cmd+shift+h, cmd+shift+c, cmd+shift+s | link hints, copy context, send context |
| cmd+k, cmd+= / cmd+- / cmd+0 | clear, font size |

## Settings

These are the defaults:

```
scrollback_lines = 10000
shell = nil  -- default pane command, e.g. {"/bin/zsh", "-l"}; nil = $SHELL
shell_integration = true
paste_confirm_bytes = 5242880
open_handler = nil  -- uses $VISUAL / $EDITOR
status_bar = false
confirm_close_running = true
copy_on_select = false
option_as_alt = true
cursor_blink = false
notifications = true
bold_is_bright = false
theme_light = "Ladybird Day"
follow_system_appearance = false
padding = 8
line_height = 1.2
```

## Themes

There are 12 built-in themes: Ladybird Night (the default), Ladybird Day, Tokyo Night, Catppuccin Mocha, Catppuccin Latte, Gruvbox Dark, Nord, Dracula, Solarized Dark, Solarized Light, One Dark and Rosé Pine. Their sources are listed in `themes/SOURCES.md`.

To add your own, put JSON files in the same format in `$LADYBIRD_HOME/themes/*.json`. A user theme with a built-in theme's name replaces the built-in one.

## Safety

`init.lua` is your own trusted code, as it is in other terminals' configs. `io`, `os` and `require` are available, but `debug` and loading C modules are not.

A watchdog stops Lua code that runs too long: 5 s for loading, and 30 s for each action or handler. Time spent waiting on `ui.pick`, `ui.input` or server calls doesn't count. Lua runs on its own thread, never on the server's event loop.
