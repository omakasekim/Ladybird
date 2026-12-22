# Changelog

All notable changes to Ladybird. Versioning: 0.0.X for fixes, 0.X.0 for features.

## 0.2.0 (2026-12-22)

### Agents
- `lb mcp`: a Model Context Protocol server on stdio, supporting both the 2026-07-28 and the
  legacy `initialize` protocol eras, with an optional `--read-only` mode. See `docs/mcp.md`.
- Session tree: forked panes record their parent, fork point and branch label (`lb tree`,
  `lb branch`). `lb session export` / `lb session import` save and restore a whole session.
- Agent supervisor: `lb agent spawn|ls|watch|pending|answer|wait`, with permission prompts
  routed to whoever answers them.

### Terminal graphics
- Kitty graphics protocol (transmit, place, delete, query, chunking, zlib, unicode placeholders,
  z-index), Sixel and iTerm2 inline images, drawn from a GPU atlas. See `docs/graphics.md`.

### Remote
- New `lb-remote` crate: `wss://` with trust-on-first-use certificate pins (`lb known` to list
  or forget them), a `servers.json` registry, and `lb connect ssh <host>`, which reaches a remote
  server through an SSH tunnel. Also `lb connect`, `lb servers`, `lb disconnect`, and
  `lb forward` for TCP port forwarding over the server connection.
- The server sniffs TLS on its TCP listener and refuses plain `/ws` from the network when TLS is
  on. The GUI pins `wss` endpoints and re-tunnels SSH endpoints. It uploads dropped files in
  chunks, shown with a progress bar in the Activity list. Clipboard sync tags each change with its
  source, so two servers no longer echo a copy back and forth.
- Settings: adding a `wss://` server takes an optional certificate fingerprint. A pin mismatch is
  shown inline with the `lb known forget HOST:PORT` command.

### Workflows
- Nine built-in Lua recipes (`agent-grid`, `review-loop`, `dev-stack`, `project`, `git-flow`,
  `notify-on-wait`, `ssh-hosts`, `theme-schedule`, `scratchpad`), loaded with
  `require("recipes.<name>")`. A copy in `~/.ladybird/recipes/` overrides the built-in one.
- Per-project `.ladybird.lua` / `ladybird.toml`, trusted on first use (by sha256). Lua timers
  (`after`, `every`, `cancel`). An annotated `examples/init.lua`. See `docs/recipes.md`.

### Configuration
- Hot reload: `ladybirdd` watches `init.lua`, `settings.lua`, `themes/*.json` and `lua/**` and
  reloads 200 ms after the last save. A save measured 213 ms from write to `config.changed`
  in the integration test. Errors show in a small toast with the file and line, and the last
  good config stays active.
- Settings changed in the GUI are written to `settings.lua`, which loads after `init.lua`.
  Ladybird never writes `init.lua`. A broken `settings.lua` does not discard `init.lua`.
- `lb config check|get|set|unset|path|docs`. `check`, `path` and `docs` work offline, and `check`
  exits 1 on errors, with "did you mean" hints for unknown settings.
- New settings: `follow_system_appearance` with `theme_light` / `theme_dark`, `font.fallback`
  and `font.ligatures`.
- `docs/config.md`: a settings, actions and keymap reference generated from `lb-config`. A test
  keeps it in sync.

### GUI
- A complete macOS menu (Ladybird, Shell, Edit, View, Window, Help). Every item runs a Ladybird
  action, and key equivalents come from your bindings.
- Hangul input: a key that ends a composition (space, enter, escape, backspace) is no longer
  lost after the commit.
- Settings panel: every control is reachable from the keyboard and every change persists. Adds
  switches for system appearance, ligatures and the status bar.
- Light and dark themes switch with the macOS appearance when `follow_system_appearance` is on.
- Optional programming ligatures (off by default; never across the cursor), and font fallback
  families.
- The tab bar scrolls when tabs overflow, with fades at the edges, and never wraps.
- The command palette shows recent commands first, ranked by frequency and recency.
- The session picker previews the last 3 lines of each pane, as text.
- Keyboard pane resize starts in 2 % steps and speeds up to 6 % while the key is held. In
  resize mode, alt+arrow moves in 0.5 % steps.

### Performance
- Server: per-pane reader, writer, parser and waiter threads replaced by sharded kqueue I/O loops
  and an on-demand parse pool. 50 idle panes use 11 threads instead of 206. Six flooding panes
  use 13.4-13.9 s of CPU instead of 16.3-17.2 s, at the same throughput.
- GUI: an offscreen renderer and `perfbench` (feed, startup, frame allocations). Warm GPU init
  dropped from 8-9 ms to 1.3-2.3 ms on Metal. `PaneView::build` no longer allocates per frame,
  the frame scheduler was extracted with idle-wakeup tests, and a double font reload was removed.
- The end-to-end benchmark table was not re-run for 0.2.0.

### Security
- 0.2.0 fixes two high-severity issues present in 0.1.0: git `core.fsmonitor` / filter programs
  could run from a repository reached through an OSC 7 cwd, and an OSC 7711 resume rule could be
  hijacked. Details: `docs/SECURITY.md`.
- DNS-rebinding and Origin checks on the WebSocket listener, and a peer-uid check on the Unix
  socket.
- OSC 8 and URL opening are restricted to a scheme
  allowlist, and files that launch code are refused. Program text is sanitised, OSC 52 is capped,
  and files are written atomically. Lua bytecode is no longer loaded.
- Added a `fuzz/` crate with 9 targets and `deny.toml`. Details: `docs/SECURITY.md`.

### Platforms
- Linux (Wayland and X11) and FreeBSD and Windows ports behind `cfg`. On Linux, the server and
  CLI were built and run in a container and the GUI was built and linked. FreeBSD and Windows
  (gnu) were only type-checked. Linux packaging is in `packaging/linux`. Full matrix:
  `docs/platforms.md`.

### CLI
- `lb ... | grep -q` and `| head` no longer print "Broken pipe" or exit non-zero.

## 0.1.0 (2026-12-22)

First release.

### Server (`ladybirdd`)
- Owns every terminal: sessions, tabs and split layouts survive closing the GUI.
- Persistence: state and the last 4 MiB of scrollback per pane are saved and restored on start,
  including after `kill -9`; shells are respawned in their last cwd, agents through resume rules.
- Program Status Protocol (OSC 7711) plus heuristics for Claude Code, Codex, Gemini and aider.
- OSC 133 command blocks with injected zsh/bash/fish integration, OSC 7 cwd, OSC 8 links, OSC 52.
- Read-only git info per pane (repo, branch, dirty).
- Unix socket with binary terminal frames for local clients; token-protected WebSocket for remote ones.
- Lua `init.lua`: keybindings, modes, actions with pickers, event hooks, resume rules.
- Native notification fallback when no GUI is attached.

### GUI (`ladybird`)
- Native wgpu (Metal) renderer, no web view; quiet chrome: tab bar with status dots, toggled
  sidebar, session picker, command palette, activity list, settings.
- Kitty keyboard protocol, synchronized output, regex scrollback search, file:line links,
  hint mode, context copy, IME preedit, CJK and emoji fallback.

### CLI (`lb`)
- `ls run wait capture send blocks diff events status notify open do api call attach server
  kill-server new split tab label close focus zoom restart fork rename kill-session upload reload version`.
- `--json` on every command; `$LADYBIRD_PANE` as the default target inside panes;
  `LADYBIRD_NO_AUTOSTART=1` to never start a server implicitly.
- Synchronous client with no async runtime: about 2 ms to start and answer locally.
- `lb attach`: raw TTY passthrough over binary frames, ctrl+\ detaches.
- Large and binary `lb send` / `lb upload` are chunked under the 16 MiB frame cap.

### Packaging
- `Ladybird.app` bundle script (ad-hoc signed), opt-in `lb` installer, app and menu bar icons.
- Agent skill: `skills/ladybird/SKILL.md`.
