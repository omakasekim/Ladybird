# Configuration

Ladybird is configured with embedded Lua 5.4 (no system Lua installation required). Files live under `$LADYBIRD_HOME` (default `~/.ladybird`):

- `init.lua` -- optional user config. Edit this file for keymaps, modes, actions, event handlers and settings.
- `settings.lua` -- written by the GUI Settings panel and loaded immediately after `init.lua`, so its values override `init.lua`. Ladybird never modifies `init.lua`.
- `themes/*.json` -- custom themes in the same JSON format as built-in themes. A user theme with the same name as a built-in theme replaces it.

Changes hot reload on save (or via `config.reload`). Validate your configuration with `lb config check`. Errors include the file and line number (for example `init.lua:12: ...` or `settings.lua:4: ...`); a broken `settings.lua` does not discard `init.lua`.

## Lua API

All functions live on the global `ladybird` table:

| Function | Description |
|---|---|
| `ladybird.set { ... }` | Set `theme`, `font = { family, size, fallback, ligatures }`, and any setting below. Unknown keys are passed through for the GUI. |
| `ladybird.bind(keys, action, args?)` | Bind a key chord or sequence to a built-in action name, Lua action name, or function. Replaces any earlier binding for the same keys. |
| `ladybird.unbind(keys)` | Remove a binding, including a default one. |
| `ladybird.mode(name, bindings)` | Define a key mode from a list of `{ keys, action, args? }` entries. Enter with `mode.enter { name }` and leave with `mode.exit`. |
| `ladybird.action(name, description, fn)` | Register a custom palette action receiving `(ctx, args)` where `ctx` has `session`, `tab`, `pane` and `args`. |
| `ladybird.on(event, fn)` | Subscribe to server events (`pane.status`, `pane.exited`, `pane.title`, `pane.cwd`, `pane.bell`, `notify`, `state.changed`, or `"*"`). |
| `ladybird.run { command, label?, cwd?, split?, env?, session? }` | Start a command in a new tab or split and return `{ pane }`. Also accepts a command string. |
| `ladybird.send(target, text)` | Type text into a pane identified by id or label. |
| `ladybird.capture(target, opts?)` | Return text from a pane (`{ scrollback?, lines?, block? }`). |
| `ladybird.notify { title, body, target? }` | Send a desktop notification. Also accepts a body string. |
| `ladybird.ui.pick { title, items, timeout? }` | Show a picker in the invoking GUI and return the chosen item, or `nil` if cancelled. |
| `ladybird.ui.input { title, placeholder?, timeout? }` | Show a text prompt in the invoking GUI and return the string, or `nil` if cancelled. |
| `ladybird.resume_rule(program, argv)` | Set the command used to restart `program` after session restore. |
| `ladybird.state()` | Return the full `state.get` result from the server. |

`font.fallback` and `font.ligatures` can be configured inside `ladybird.set { font = { ... } }`, and are stored under `settings.font_fallback` and `settings.font_ligatures` in `Config`.

## Settings

| Key | Type | Default | Description |
|---|---|---|---|
| `theme` | string | `"Ladybird Night"` | Active theme name (built-in or from themes/*.json). |
| `theme_dark` | string | `"Ladybird Night"` | Dark theme used when follow_system_appearance is true. |
| `theme_light` | string | `"Ladybird Day"` | Light theme used when follow_system_appearance is true. |
| `follow_system_appearance` | bool | `false` | Switch automatically between theme_light and theme_dark with system appearance. |
| `font.family` | string | `"Menlo"` | Primary monospace font family (defaults to "Menlo" on macOS, "monospace" elsewhere). |
| `font.size` | number | `13` | Font size in logical points (range 4..=96). |
| `font.fallback` | list of strings | `{}` | Fallback font families tried before built-ins (stored in settings.font_fallback). |
| `font.ligatures` | bool | `false` | Enable programming ligatures (stored in settings.font_ligatures). |
| `font.features` | list of strings | `{}` | OpenType features for the terminal font: "calt", "ss01", "-liga" (off), "cv05=2" (stored in settings.font_features). |
| `font.weight` | number\|null | `nil` | Weight (wght axis, 100..1000) of a variable terminal font; bold is 300 heavier (stored in settings.font_weight). |
| `locale` | string | `"auto"` | GUI language: "auto" (system preferred languages, then LANG), "en" or "ko". |
| `padding` | number | `8` | Inner terminal pane padding in logical px (range 0..=64). |
| `line_height` | number | `1.2` | Line height multiplier relative to font size (range 0.8..=3.0). |
| `scrollback_lines` | number | `10000` | Maximum lines retained in pane scrollback (>= 0). |
| `shell` | argv\|null | `nil` | Default pane command as an argv table; nil launches $SHELL as a login shell. |
| `shell_integration` | bool | `true` | Enable shell integration hooks for prompts, cwd and command blocks. |
| `paste_confirm_bytes` | number | `5242880` | Confirm pastes larger than this many bytes (>= 0). |
| `open_handler` | string\|null | `nil` | Command template for opening files (e.g. "zed {file}:{line}:{col}"); nil uses $VISUAL/$EDITOR. |
| `status_bar` | bool | `false` | Show the bottom status bar. |
| `confirm_close_running` | bool | `true` | Ask for confirmation before closing a pane with a running process. |
| `copy_on_select` | bool | `false` | Copy text to the clipboard as soon as it is selected. |
| `option_as_alt` | bool | `true` | Treat the macOS Option key as Alt/Meta in the terminal. |
| `cursor_blink` | bool | `false` | Blink the terminal cursor. |
| `cursor_smooth` | bool | `false` | Glide the cursor to its new cell over about 90 ms (big jumps snap). |
| `notifications` | bool | `true` | Allow desktop notifications. |
| `bold_is_bright` | bool | `false` | Render bold ANSI colours 0-7 using the bright 8-15 palette. |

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
| `pane.fork` | Fork pane (same cwd, resume the agent) |
| `pane.restart` | Restart the pane's command |
| `tab.new` | New tab |
| `tab.close` | Close tab |
| `tab.next` | Next tab |
| `tab.prev` | Previous tab |
| `tab.goto` | Go to tab N |
| `session.new` | New session |
| `session.picker` | Switch session |
| `palette.open` | Command palette |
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
| `search.open` | Search scrollback |
| `history.open` | Command history |
| `block.prev` | Jump to previous command |
| `block.next` | Jump to next command |
| `block.copy_output` | Copy command output |
| `hints.open` | Open a link or file on screen |
| `context.copy` | Copy context (output, cwd, selection) |
| `context.send` | Send context to another pane |
| `config.reload` | Reload config |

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
| `cmd+shift+]` | `tab.next` | - |
| `cmd+shift+[` | `tab.prev` | - |
| `ctrl+tab` | `tab.next` | - |
| `ctrl+shift+tab` | `tab.prev` | - |
| `cmd+n` | `session.new` | - |
| `cmd+o` | `session.picker` | - |
| `cmd+p` | `palette.open` | - |
| `cmd+shift+p` | `palette.open` | - |
| `cmd+j` | `activity.toggle` | - |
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
| `cmd+shift+h` | `hints.open` | - |
| `cmd+shift+c` | `context.copy` | - |
| `cmd+shift+s` | `context.send` | - |
| `cmd+shift+,` | `config.reload` | - |
| `cmd+alt+left` | `pane.focus.left` | - |
| `cmd+ctrl+left` | `pane.resize.left` | - |
| `cmd+alt+right` | `pane.focus.right` | - |
| `cmd+ctrl+right` | `pane.resize.right` | - |
| `cmd+alt+up` | `pane.focus.up` | - |
| `cmd+ctrl+up` | `pane.resize.up` | - |
| `cmd+alt+down` | `pane.focus.down` | - |
| `cmd+ctrl+down` | `pane.resize.down` | - |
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
| `ctrl+alt+shift+]` | `tab.next` | - |
| `ctrl+alt+shift+[` | `tab.prev` | - |
| `ctrl+tab` | `tab.next` | - |
| `ctrl+shift+tab` | `tab.prev` | - |
| `ctrl+shift+n` | `session.new` | - |
| `ctrl+shift+o` | `session.picker` | - |
| `ctrl+shift+p` | `palette.open` | - |
| `ctrl+alt+shift+p` | `palette.open` | - |
| `ctrl+shift+j` | `activity.toggle` | - |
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
| `ctrl+alt+shift+h` | `hints.open` | - |
| `ctrl+alt+shift+c` | `context.copy` | - |
| `ctrl+alt+shift+s` | `context.send` | - |
| `ctrl+alt+shift+,` | `config.reload` | - |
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
