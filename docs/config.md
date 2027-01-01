# Configuration

Ladybird is configured with embedded Lua 5.4 (no system Lua installation required). Files live under `$LADYBIRD_HOME` (default `~/.ladybird`):

- `init.lua` -- optional user config. Edit this file for keymaps, modes, actions, event handlers and settings.
- `settings.lua` -- written by the GUI Settings panel and loaded immediately after `init.lua`, so its values override `init.lua`. Ladybird never modifies `init.lua`. Every setting below can be changed in the panel; "Reset" there removes the value from this file again.
- `themes/*.json` -- custom themes in the same JSON format as built-in themes. A user theme with the same name as a built-in theme replaces it.

Changes hot reload on save (or via `config.reload`). Validate your configuration with `lb config check`. Errors include the file and line number (for example `init.lua:12: ...` or `settings.lua:4: ...`); a broken `settings.lua` does not discard `init.lua`, and while `init.lua` is broken the last version that loaded stays in effect.

## Lua API

All functions live on the global `ladybird` table:

| Function | Description |
|---|---|
| `ladybird.set { ... }` | Set `theme`, `font = { family, size, fallback, ligatures }`, and any setting below. Unknown keys are passed through for the GUI. |
| `ladybird.bind(keys, action, args?)` | Bind a key chord or sequence to a built-in action name, Lua action name, or function. Replaces any earlier binding for the same keys. |
| `ladybird.unbind(keys)` | Remove a binding, including a default one. |
| `ladybird.mode(name, bindings)` | Define a key mode from a list of `{ keys, action, args? }` entries. Enter with `mode.enter { name }` and leave with `mode.exit`. |
| `ladybird.action(name, description, fn)` | Register a custom palette action receiving `(ctx, args)` where `ctx` has `session`, `tab`, `pane` and `args`. |
| `ladybird.on(event, fn)` | Subscribe to server events (`pane.status`, `pane.exited`, `pane.title`, `pane.cwd`, `pane.bell`, `pane.attention`, `notify`, `state.changed`, `config.changed`, `fleet.changed`, or `"*"`). |
| `ladybird.run { command, label?, cwd?, split?, env?, session? }` | Start a command in a new tab or split and return `{ pane }`. Also accepts a command string. |
| `ladybird.send(target, text)` | Type text into a pane identified by id or label. |
| `ladybird.capture(target, opts?)` | Return text from a pane (`{ scrollback?, lines?, block? }`). |
| `ladybird.notify { title, body, target? }` | Send a desktop notification. Also accepts a body string. |
| `ladybird.ui.pick { title, items, timeout? }` | Show a picker in the invoking GUI and return the chosen item, or `nil` if cancelled. |
| `ladybird.ui.input { title, placeholder?, timeout? }` | Show a text prompt in the invoking GUI and return the string, or `nil` if cancelled. |
| `ladybird.resume_rule(program, argv)` | Set the command used to restart `program` after session restore. |
| `ladybird.layout(name, spec)` | Declare a workspace layout (tabs, splits, cwd, commands, env, titles) for `lb layout load`; see docs/sessions.md. |
| `ladybird.state()` | Return the full `state.get` result from the server. |
| `ladybird.call(method, params)` | Call any server method (`lb api` lists them) and return its result. |
| `ladybird.after(seconds, fn)`, `ladybird.every(seconds, fn)`, `ladybird.cancel(id)` | Timers; the first two return an id. See docs/recipes.md. |
| `ladybird.trust`, `ladybird.recipes`, `ladybird.reload()`, `ladybird.sha256(s)` | Helpers for recipes and project files; see docs/recipes.md. |
| `ladybird.home`, `ladybird.version`, `ladybird.platform` | `$LADYBIRD_HOME`, the Ladybird version, and `macos` or `linux`. |

`font.fallback` and `font.ligatures` can be configured inside `ladybird.set { font = { ... } }`, and are stored under `settings.font_fallback` and `settings.font_ligatures` in `Config`.

## Settings

| Key | Type | Default | Description |
|---|---|---|---|
| `theme` | string | `"Ladybird Night"` | Theme (built-in or from themes/*.json). Setting it turns follow_system_appearance off, unless that is set too. |
| `theme_dark` | string | `"Ladybird Night"` | Dark theme used when follow_system_appearance is true. |
| `theme_light` | string | `"Ladybird Day"` | Light theme used when follow_system_appearance is true. |
| `follow_system_appearance` | bool | `true` | Switch between theme_light and theme_dark with the system's appearance. Off once theme is set. |
| `font.family` | string | `"Menlo"` | Primary monospace font family (defaults to "Menlo" on macOS, "monospace" elsewhere). |
| `font.size` | number | `13` | Font size in logical points (range 4..=96). |
| `font.fallback` | list of strings | `{}` | Fallback font families tried before built-ins (stored in settings.font_fallback). |
| `font.ligatures` | bool | `false` | Enable programming ligatures (stored in settings.font_ligatures). |
| `font.features` | list of strings | `{}` | OpenType features for the terminal font: "calt", "ss01", "-liga" (off), "cv05=2" (stored in settings.font_features). |
| `font.weight` | number\|null | `nil` | Weight (wght axis, 100..1000) of a variable terminal font; bold is 300 heavier (stored in settings.font_weight). |
| `text.bidi` | string | `"implicit"` | Right-to-left text (Hebrew, Arabic): "implicit" reorders each row for display with the Unicode Bidirectional Algorithm (the grid, cursor and selection stay logical; programs can switch to explicit mode with CSI 8 l), "off" never reorders. Set with ladybird.set { text = { bidi = ... } } (stored in settings.text_bidi). See docs/bidi.md. |
| `graphics.max_mb` | number | `512` | Image memory (kitty, sixel, iTerm2) of all panes together in MiB, in the server and in the GUI; the least recently used images are freed first. 0 keeps only the per-pane caps. Set with ladybird.set { graphics = { max_mb = ... } } (stored in settings.graphics_max_mb). See docs/graphics.md. |
| `graphics.animation` | string | `"focused"` | When animated images (kitty frames, GIFs) play: "focused" (only while the window has focus), "always", or "off" (first frame). Only images on screen animate. Stored in settings.graphics_animation. |
| `locale` | string | `"auto"` | GUI language: "auto" (system preferred languages, then LANG), "en" or "ko". |
| `padding` | number | `8` | Space around the text of a pane in logical px (range 0..=64); the sides get 2 px more, for the command marks. |
| `line_height` | number | `1.0` | Line height as a multiple of the font's own (range 0.8..=3.0). |
| `scrollback_lines` | number | `10000` | Lines of scrollback kept per pane (0..=1000000). New panes only. |
| `scrollback_compress` | bool | `true` | Keep the older scrollback of quiet panes compressed in memory, in the server and in the GUI. Lines are compressed once a pane has paused. Only when all panes together hold more than 256 MiB that is not compressed yet, the server does it at once. |
| `shell` | argv\|null | `nil` | Default pane command as an argv table; nil launches $SHELL as a login shell. |
| `shell_integration` | bool | `true` | Enable shell integration hooks for prompts, cwd and command blocks. |
| `paste_confirm_bytes` | number | `5242880` | Confirm pastes larger than this many bytes (>= 0). |
| `open_handler` | string\|null | `nil` | Command template for opening files (e.g. "zed {file}:{line}:{col}"); nil uses $VISUAL/$EDITOR when that is a graphical editor, else the system default app. |
| `status_bar` | bool | `false` | Show the bottom status bar. |
| `confirm_close_running` | bool | `false` | Ask before closing a pane, tab or session where a command or an agent is still running. |
| `undo_close_s` | number | `8` | Seconds a pane, tab or session closed in the GUI can be brought back with everything still running (`close.undo`); 0 ends it at once (range 0..=60). |
| `reduce_motion` | string | `"auto"` | Less motion in the GUI (no pulsing dots, no gliding or blinking cursor, scrolling by whole lines): "auto" follows the system setting, "on" or "off". |
| `increase_contrast` | string | `"auto"` | Stronger borders and text in the GUI chrome: "auto" follows the system setting, "on" or "off". |
| `copy_on_select` | bool | `false` | Copy text to the clipboard as soon as it is selected. |
| `option_as_alt` | bool | `true` | Treat the macOS Option key as Alt/Meta in the terminal. |
| `cursor_blink` | bool | `false` | Blink the terminal cursor. |
| `cursor_smooth` | bool | `false` | Glide the cursor to its new cell over about 90 ms (big jumps snap). |
| `smooth_scroll` | bool | `true` | Scroll the scrollback by pixels: a trackpad moves the rows with your fingers, a wheel notch glides. Programs still get whole lines. Off when reduce_motion is on. |
| `block_marks` | string | `"failed"` | Gutter marks next to command blocks: "failed" (failed commands only), "all" (every command, coloured by exit status) or "off". |
| `block_header` | string | `"auto"` | Sticky header with the command whose prompt scrolled away: "auto" (while scrolled back or while it runs), "always" or "off". |
| `predictive_echo` | string | `"auto"` | Show what you type before the server's echo arrives, fainter and underlined until it is confirmed: "auto" (remote panes, while the connection is slow), "always" (every pane) or "never". See ssh.md. |
| `notifications` | bool | `false` | Desktop (OS) notifications when a background pane needs you or fails. Off by default; in-app badges, the activity list and the agents overview work either way. See attention.md. |
| `agents` | table | `{}` | Agents of your own for `lb agent spawn`, fleets and plans: `{ opencode = { command = {"opencode"}, prompt = "--prompt", resume = {"--continue"} } }`. `command` is the name when it is left out, `prompt` the option before the prompt (left out: the prompt comes last), `resume` what opens the last conversation after a restart (left out: a new one starts). See mcp.md. |
| `attention` | table | `{ input_after = 2, stall_after = 30, patterns = {} }` | Agent awareness: seconds of quiet before a running command's cursor line is checked for an input prompt, seconds before it counts as stalled, and extra case-insensitive substrings that mean an agent asks you something. See attention.md. |
| `bold_is_bright` | bool | `false` | Render bold ANSI colours 0-7 using the bright 8-15 palette. |
| `copy_mode_keys` | string | `"vi"` | Copy mode key set: "vi" or "emacs" (see Copy mode below). |
| `hint_kinds` | list of strings | `{ "url", "path", "uuid", "ip", "hash", "number" }` | Built-in quick-select kinds labelled by hints.select / hints.open (see Quick select below). |
| `hint_patterns` | list of tables | `{}` | Extra quick-select patterns: { name, regex, open? }; open is an http(s)/mailto URL template where {0} is the match. |
| `ai` | table | `{ enabled = false, endpoint = "http://127.0.0.1:11434", model = "qwen2.5:1.5b", max_context_lines = 200, allow_remote = false }` | Opt-in local model help (lb ask, lb explain, palette "Explain last failure"). Off by default; the endpoint must be loopback unless allow_remote = true. Also: api = "auto"\|"ollama"\|"openai", timeout_s = 60. See SECURITY.md "Local AI". |
| `history` | table | `{ enabled = true, private = false, output_lines = 20, default_excludes = true, exclude = {}, retention_days = 365, max_mb = 256 }` | Command history behind `lb history` and the history picker (see Command history below). |

## Command history

`ladybird.set { history = { ... } }` (or flat `history.<key>` settings) configures the server-side command history behind `lb history` and the history picker:

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | bool | `true` | Record finished commands (OSC 133 blocks). |
| `private` | bool | `false` | Never store output for any pane (per pane: the `history.private { target, on }` method). |
| `output_lines` | number | `20` | Output lines kept from the head and the tail of each command (max 500). |
| `default_excludes` | bool | `true` | Redact well-known secrets (tokens, keys, passwords in URLs) before storing. |
| `exclude` | list of strings | `{}` | Extra regexes: matching commands are not recorded, matching output is redacted. |
| `retention_days` | number | `365` | Drop entries older than this (0 = keep forever). After a clock jump of over 180 days nothing expires for a week. |
| `max_mb` | number | `256` | Size cap of `history.db` in MiB (at least 1). |

A command typed with a leading space is never recorded.

## Keys

A chord is its modifiers and a key, joined with `+`: `cmd+shift+d`. The modifiers are `cmd ctrl alt shift`. The key is a letter, a digit, a symbol as it is typed (`%`, `"`, `?`), `plus`, `enter tab space backspace escape delete insert home end pageup pagedown up down left right` or `f1` to `f24`.

Several chords with spaces between them are a sequence. For `ctrl+b %` press ctrl+b, let go, and press `%` within 1.5 seconds. A second key that is not bound does nothing.

The letter printed on the key counts, whatever is selected: `ctrl+c` is the same key with a Hangul, Cyrillic or Greek layout. The second key of a sequence and the letters of copy mode, of labels and of key modes are commands with an input method too. A syllable that is being composed is finished first, and typed where it is shown.

## Built-in actions

| Action | Description |
|---|---|
| `split.right` | Split pane to the right |
| `split.below` | Split pane below |
| `split.left` | Split pane to the left |
| `split.above` | Split pane above |
| `pane.close` | Close pane |
| `pane.zoom` | Zoom pane (toggle) |
| `pane.focus.left` | Focus pane to the left |
| `pane.focus.right` | Focus pane to the right |
| `pane.focus.up` | Focus pane above |
| `pane.focus.down` | Focus pane below |
| `pane.resize.left` | Grow pane to the left |
| `pane.resize.right` | Grow pane to the right |
| `pane.resize.up` | Grow pane upwards |
| `pane.resize.down` | Grow pane downwards |
| `pane.move.left` | Move the pane left: it trades places with its neighbour |
| `pane.move.right` | Move the pane right |
| `pane.move.up` | Move the pane up |
| `pane.move.down` | Move the pane down |
| `pane.fork` | Fork pane (same cwd, resume the agent) |
| `pane.restart` | Restart the pane's command |
| `tab.new` | New tab |
| `tab.close` | Close tab |
| `tab.next` | Next tab |
| `tab.prev` | Previous tab |
| `tab.goto` | Go to tab N (args: { index }; 0 is the first, -1 the last) |
| `tab.rename` | Rename the tab |
| `session.new` | New session |
| `session.picker` | Switch session |
| `session.rename` | Rename the session |
| `session.close` | Close the session and its panes |
| `close.undo` | Bring back the last closed pane, tab or session (for `undo_close_s` seconds) |
| `layouts.open` | Workspace layouts: preview, open, save, rename, delete |
| `layouts.save` | Save the session as a layout |
| `palette.open` | Command palette |
| `palette.keys` | Keyboard shortcuts: the palette with only the actions that have keys |
| `welcome.open` | Getting started: the card of the first window; again: close it |
| `activity.toggle` | Activity list |
| `sidebar.toggle` | Sidebar |
| `settings.open` | Settings |
| `mode.enter` | Enter a key mode |
| `mode.exit` | Leave the key mode |
| `copy` | Copy selection |
| `paste` | Paste |
| `font.bigger` | Bigger font |
| `font.smaller` | Smaller font |
| `font.reset` | Reset font size |
| `clear` | Clear screen and scrollback |
| `search.open` | Search scrollback; again, while the field is open: in all panes |
| `search.all` | Search the scrollback of all panes |
| `history.open` | Command history |
| `review.open` | Review agent worktrees (diffs, approve, request changes) |
| `block.prev` | Jump to previous command |
| `block.next` | Jump to next command |
| `block.copy_output` | Copy command output |
| `block.copy_last_output` | Copy the last command's output |
| `block.copy_command` | Copy the command line of a block |
| `block.copy_block` | Copy a block's command and output |
| `block.select` | Select a block's output |
| `block.menu` | Command block actions (copy, rerun, pager, search, fold, send) |
| `block.rerun` | Run a block's command again |
| `block.search` | Find in a block's output |
| `block.fold` | Fold or unfold a block's output (view only) |
| `block.unfold_all` | Unfold every folded output |
| `block.pager` | Open a block's output in a pager pane (less) |
| `block.send` | Send a block's command and output to an agent pane |
| `block.goto` | Jump to a block by id (args: { id }) |
| `hints.open` | Open a link or file on screen |
| `hints.select` | Quick select: label URLs, paths, hashes, IPs, UUIDs and numbers; a label copies, shift+label opens |
| `copy_mode.open` | Copy mode: move over the scrollback and select with the keyboard (vi or emacs keys) |
| `context.copy` | Copy context (output, cwd, selection) |
| `context.send` | Send context to another pane |
| `config.reload` | Reload config |
| `config.edit` | Open init.lua in your editor |
| `server.log` | Open the server log in your editor |
| `app.quit` | Quit Ladybird (sessions keep running) |
| `runbook.open` | Run a Markdown runbook near the focused pane, step by step, with a side panel |
| `ai.explain` | Explain the last failed command with a local model (only when ai.enabled; the suggested command is pasted, never run) |
| `domain.pick` | New tab on an SSH host: a registered server, a ~/.ssh/config host or a plain shell |
| `fleet.open` | Fleets: what several agents made of one task, side by side; look at one, merge it, clean up |
| `agents.overview` | Agents overview: every agent pane with its state, what it waits for, last line and time |
| `agents.next` | Go to the next pane that waits for you, then to failures nobody has seen |

## Default keymap

### macOS

| Keys | Action | Args |
|---|---|---|
| `cmd+d` | `split.right` | - |
| `cmd+shift+d` | `split.below` | - |
| `cmd+w` | `pane.close` | - |
| `cmd+shift+enter` | `pane.zoom` | - |
| `cmd+shift+f` | `pane.fork` | - |
| `cmd+shift+r` | `pane.restart` | - |
| `cmd+t` | `tab.new` | - |
| `cmd+shift+w` | `tab.close` | - |
| `cmd+shift+t` | `close.undo` | - |
| `cmd+shift+]` | `tab.next` | - |
| `cmd+shift+[` | `tab.prev` | - |
| `ctrl+tab` | `tab.next` | - |
| `ctrl+shift+tab` | `tab.prev` | - |
| `cmd+n` | `session.new` | - |
| `cmd+o` | `session.picker` | - |
| `cmd+p` | `palette.open` | - |
| `cmd+shift+p` | `palette.open` | - |
| `cmd+j` | `activity.toggle` | - |
| `cmd+shift+j` | `agents.next` | - |
| `cmd+b` | `sidebar.toggle` | - |
| `cmd+,` | `settings.open` | - |
| `cmd+r` | `mode.enter` | `{"name":"resize"}` |
| `cmd+c` | `copy` | - |
| `cmd+v` | `paste` | - |
| `cmd+=` | `font.bigger` | - |
| `cmd+plus` | `font.bigger` | - |
| `cmd+-` | `font.smaller` | - |
| `cmd+0` | `font.reset` | - |
| `cmd+k` | `clear` | - |
| `cmd+f` | `search.open` | - |
| `cmd+y` | `history.open` | - |
| `cmd+up` | `block.prev` | - |
| `cmd+down` | `block.next` | - |
| `cmd+shift+o` | `block.copy_output` | - |
| `cmd+shift+b` | `block.menu` | - |
| `cmd+shift+m` | `block.select` | - |
| `cmd+shift+z` | `block.fold` | - |
| `cmd+shift+h` | `hints.open` | - |
| `cmd+shift+c` | `context.copy` | - |
| `cmd+shift+s` | `context.send` | - |
| `cmd+shift+,` | `config.reload` | - |
| `cmd+q` | `app.quit` | - |
| `cmd+shift+x` | `copy_mode.open` | - |
| `cmd+shift+a` | `hints.select` | - |
| `cmd+alt+left` | `pane.focus.left` | - |
| `cmd+ctrl+left` | `pane.resize.left` | - |
| `cmd+alt+right` | `pane.focus.right` | - |
| `cmd+ctrl+right` | `pane.resize.right` | - |
| `cmd+alt+up` | `pane.focus.up` | - |
| `cmd+ctrl+up` | `pane.resize.up` | - |
| `cmd+alt+down` | `pane.focus.down` | - |
| `cmd+ctrl+down` | `pane.resize.down` | - |
| `cmd+alt+shift+left` | `pane.move.left` | - |
| `cmd+alt+shift+right` | `pane.move.right` | - |
| `cmd+alt+shift+up` | `pane.move.up` | - |
| `cmd+alt+shift+down` | `pane.move.down` | - |
| `cmd+alt+shift+d` | `split.left` | - |
| `cmd+alt+shift+u` | `split.above` | - |
| `cmd+1` | `tab.goto` | `{"index":0}` |
| `cmd+2` | `tab.goto` | `{"index":1}` |
| `cmd+3` | `tab.goto` | `{"index":2}` |
| `cmd+4` | `tab.goto` | `{"index":3}` |
| `cmd+5` | `tab.goto` | `{"index":4}` |
| `cmd+6` | `tab.goto` | `{"index":5}` |
| `cmd+7` | `tab.goto` | `{"index":6}` |
| `cmd+8` | `tab.goto` | `{"index":7}` |
| `cmd+9` | `tab.goto` | `{"index":-1}` |

### Linux and other platforms

| Keys | Action | Args |
|---|---|---|
| `ctrl+shift+d` | `split.right` | - |
| `ctrl+alt+shift+d` | `split.below` | - |
| `ctrl+shift+w` | `pane.close` | - |
| `ctrl+alt+shift+enter` | `pane.zoom` | - |
| `ctrl+alt+shift+f` | `pane.fork` | - |
| `ctrl+alt+shift+r` | `pane.restart` | - |
| `ctrl+shift+t` | `tab.new` | - |
| `ctrl+alt+shift+w` | `tab.close` | - |
| `ctrl+alt+shift+t` | `close.undo` | - |
| `ctrl+alt+shift+]` | `tab.next` | - |
| `ctrl+alt+shift+[` | `tab.prev` | - |
| `ctrl+tab` | `tab.next` | - |
| `ctrl+shift+tab` | `tab.prev` | - |
| `ctrl+shift+n` | `session.new` | - |
| `ctrl+shift+o` | `session.picker` | - |
| `ctrl+shift+p` | `palette.open` | - |
| `ctrl+alt+shift+p` | `palette.open` | - |
| `ctrl+shift+j` | `activity.toggle` | - |
| `ctrl+alt+shift+j` | `agents.next` | - |
| `ctrl+shift+b` | `sidebar.toggle` | - |
| `ctrl+shift+,` | `settings.open` | - |
| `ctrl+shift+r` | `mode.enter` | `{"name":"resize"}` |
| `ctrl+shift+c` | `copy` | - |
| `ctrl+shift+v` | `paste` | - |
| `ctrl+shift+=` | `font.bigger` | - |
| `ctrl+shift+plus` | `font.bigger` | - |
| `ctrl+shift+-` | `font.smaller` | - |
| `ctrl+shift+0` | `font.reset` | - |
| `ctrl+shift+k` | `clear` | - |
| `ctrl+shift+f` | `search.open` | - |
| `ctrl+shift+y` | `history.open` | - |
| `ctrl+shift+up` | `block.prev` | - |
| `ctrl+shift+down` | `block.next` | - |
| `ctrl+alt+shift+o` | `block.copy_output` | - |
| `ctrl+alt+shift+b` | `block.menu` | - |
| `ctrl+alt+shift+m` | `block.select` | - |
| `ctrl+alt+shift+z` | `block.fold` | - |
| `ctrl+alt+shift+h` | `hints.open` | - |
| `ctrl+alt+shift+c` | `context.copy` | - |
| `ctrl+alt+shift+s` | `context.send` | - |
| `ctrl+alt+shift+,` | `config.reload` | - |
| `ctrl+shift+q` | `app.quit` | - |
| `ctrl+shift+x` | `copy_mode.open` | - |
| `ctrl+shift+space` | `hints.select` | - |
| `ctrl+alt+left` | `pane.focus.left` | - |
| `ctrl+alt+shift+left` | `pane.resize.left` | - |
| `ctrl+alt+right` | `pane.focus.right` | - |
| `ctrl+alt+shift+right` | `pane.resize.right` | - |
| `ctrl+alt+up` | `pane.focus.up` | - |
| `ctrl+alt+shift+up` | `pane.resize.up` | - |
| `ctrl+alt+down` | `pane.focus.down` | - |
| `ctrl+alt+shift+down` | `pane.resize.down` | - |
| `ctrl+alt+d` | `split.left` | - |
| `ctrl+alt+u` | `split.above` | - |
| `alt+1` | `tab.goto` | `{"index":0}` |
| `alt+2` | `tab.goto` | `{"index":1}` |
| `alt+3` | `tab.goto` | `{"index":2}` |
| `alt+4` | `tab.goto` | `{"index":3}` |
| `alt+5` | `tab.goto` | `{"index":4}` |
| `alt+6` | `tab.goto` | `{"index":5}` |
| `alt+7` | `tab.goto` | `{"index":6}` |
| `alt+8` | `tab.goto` | `{"index":7}` |
| `alt+9` | `tab.goto` | `{"index":-1}` |

## Default modes

### `resize`

| Keys | Action | Args |
|---|---|---|
| `left` | `pane.resize.left` | - |
| `h` | `pane.resize.left` | - |
| `alt+left` | `pane.resize.left` | `{"amount":0.005}` |
| `shift+left` | `pane.focus.left` | - |
| `right` | `pane.resize.right` | - |
| `l` | `pane.resize.right` | - |
| `alt+right` | `pane.resize.right` | `{"amount":0.005}` |
| `shift+right` | `pane.focus.right` | - |
| `up` | `pane.resize.up` | - |
| `k` | `pane.resize.up` | - |
| `alt+up` | `pane.resize.up` | `{"amount":0.005}` |
| `shift+up` | `pane.focus.up` | - |
| `down` | `pane.resize.down` | - |
| `j` | `pane.resize.down` | - |
| `alt+down` | `pane.resize.down` | `{"amount":0.005}` |
| `shift+down` | `pane.focus.down` | - |
| `escape` | `mode.exit` | - |
| `enter` | `mode.exit` | - |
| `q` | `mode.exit` | - |

## Copy mode

`copy_mode.open` puts a cursor in the focused pane's scrollback. Move it and select with the keys below, copy, and you are back at the prompt; output keeps arriving meanwhile. Motions follow the text, so wide (Hangul, CJK) characters are one step and soft-wrapped lines are one line. The pill in the pane's corner shows the mode and the line.

### vi keys (default)

| Keys | Does |
|---|---|
| `h j k l, arrows` | Left, down, up, right |
| `w b e` | Next word, previous word, end of word |
| `W B E` | The same over WORDs (runs of non-blanks) |
| `0 ^ $` | Start, first non-blank, end of the (wrapped) line |
| `gg G` | Top of the scrollback, bottom (`5G`: line 5) |
| `ctrl+u ctrl+d` | Half a page up, down |
| `ctrl+b ctrl+f, pageup pagedown` | A page up, down |
| `H M L` | Top, middle, bottom of the view |
| `f t F T + char` | Jump to (or before) a character on the line; `;` `,` repeat |
| `%` | Matching bracket |
| `/ ?` | Search forward, backward (regex, smart case); `n` `N` repeat |
| `[[ ]]` | Previous, next prompt (OSC 133 shell integration) |
| `v V ctrl+v` | Select characters, lines, a block |
| `o` | Swap the selection ends |
| `y, enter` | Copy the selection (or the current line) and leave |
| `escape` | Clear the selection, then leave |
| `q, ctrl+c` | Leave |

### emacs keys (`copy_mode_keys = "emacs"`)

| Keys | Does |
|---|---|
| `ctrl+f ctrl+b ctrl+n ctrl+p, arrows` | Right, left, down, up |
| `alt+f alt+b` | Next word, previous word |
| `ctrl+a ctrl+e` | Start, end of the (wrapped) line |
| `alt+m` | First non-blank of the line |
| `alt+< alt+>` | Top of the scrollback, bottom |
| `ctrl+v alt+v, pagedown pageup` | A page down, up |
| `alt+r` | Cycle top, middle, bottom of the view |
| `ctrl+s ctrl+r` | Search forward, backward; again repeats |
| `alt+{ alt+}` | Previous, next prompt (OSC 133) |
| `ctrl+space` | Set the mark (start selecting) |
| `alt+ctrl+space` | Rectangle (block) selection |
| `ctrl+x ctrl+x` | Swap point and mark |
| `alt+w, enter` | Copy the region (or the current line) and leave |
| `ctrl+g` | Drop the mark, then leave |
| `q, escape` | Leave |

## Quick select

`hints.select` labels everything below on screen (all visible panes) with one or two home-row letters. Type a label to copy that text; hold shift while typing it to open it (URLs in the browser, paths in `open_handler`; the same safety rules as cmd+click). `hints.open` labels only what can be opened, and there a plain label opens and shift copies. Identical texts share a label. Backspace undoes a letter, escape leaves.

| Kind | Matches |
|---|---|
| `url` | http(s), mailto, file and other URLs, plus OSC 8 hyperlinks |
| `path` | file paths, with `:line[:col]`, `(line,col)` and traceback forms |
| `uuid` | UUIDs (8-4-4-4-12 hex) |
| `ip` | IPv4 addresses (optional `:port`) and IPv6 addresses |
| `hash` | git hashes: 7 to 40 hex digits with at least one letter and one digit |
| `number` | numbers of 3 or more digits (also decimals and 0x hex) |

Add your own with `hint_patterns` (Rust regex syntax; a capture group 1, when present, is the part that is copied):

```lua
ladybird.set {
  hint_patterns = {
    { name = "jira", regex = "\\b[A-Z][A-Z0-9]+-\\d+\\b", open = "https://jira.example.com/browse/{0}" },
  },
}
```
