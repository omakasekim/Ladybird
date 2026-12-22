# Changelog

All notable changes to Ladybird. Versioning: 0.0.X for fixes, 0.X.0 for features.

## 0.3.0 (2026-12-23)

### Sharing and recording
- `lb share create|ls|revoke`: scoped share tokens (`lbs_...`) for one session or pane, viewer
  (read-only) or controller (can type), with an expiry. The server stores only their SHA-256, in
  `shares.json` (0600). A scoped connection is limited to an allowlist of methods and events, and
  revoking a token disconnects its guests at once. See `docs/sharing.md`.
- Presence: clients report a display name and focus. The GUI shows the initials of everyone
  else who has a pane open in that pane's corner.
- `lb record` / `lb replay`: asciicast v2 recordings of a pane (input only with `--input`).
  Replay runs through the session-import sanitizer, and `--check` only validates the file.

### Parallel agents
- `lb agent spawn --worktree [NAME]` gives each agent its own git worktree and branch, so
  agents never share a checkout and resume rules resume each agent's own conversation.
  `lb agent worktrees` lists them, and `lb agent finish` reports, merges, opens a PR (`gh`) or
  discards, checking every precondition first.
- `lb plan run|status|ls|cancel|resume`: a TOML DAG of shell and agent tasks with timeouts,
  retries and success criteria. Tasks start in panes as their dependencies succeed, and a plan
  survives a server restart. See `docs/plans.md`.
- New MCP tools: `spawn_agent`, `finish_agent`, `plan_run`, `plan_status`, `plan_cancel`,
  `search_history`, `search_scrollback`.
- The sidebar shows an agents overview with counts and the next agent waiting on you.

### History and search
- A server-side command history built from OSC 133 blocks (SQLite with FTS5): command, cwd,
  exit code, duration and output. `lb history` filters by text or regex, directory, exit code,
  host, pane, session and time, and re-runs an entry. `lb search` runs a regex over the live
  scrollback of every pane on every connected server.
- A History finder in the GUI (cmd+y, ctrl+shift+y off macOS): Enter pastes the command and
  Shift/Cmd+Enter runs it.
- Measured on 100k records (release): 30.7 us per record on the writer thread, which never
  blocks the parser (max 75 us per submit, 0 dropped). Queries take 0.16-2.7 ms for selective
  searches, 11 ms for a term found in every row and 18-19 ms for a full scan of command or
  output text.

### Accessibility and languages
- A screen reader tree through AccessKit (VoiceOver, Narrator, Orca): tabs, pane text, the
  palette and pickers, settings, the paste confirmation and the activity list, with live
  announcements. It stays dormant
  until assistive technology asks for it. A full tree of 211 nodes builds in 1.0 ms, and a
  one-row change sends one node. The tree is validated with accesskit_consumer in tests; it has
  not yet been tried with a running screen reader.
- A Korean UI next to English, including the macOS menu bar. Settings has a Language row
  (Automatic, English, 한국어), reachable with Tab, and Automatic follows the system language. A missing or empty
  string is a compile error, and a test fails on any chrome string cut off in either language.

### Durability
- Crash-only persistence: a write-ahead journal of model mutations (`state.journal`, CRC-framed
  and fsynced) with periodic snapshots. A request that changes the model is answered only after
  its change is on disk. In a kill -9 test, 540 rounds over two seeds acknowledged 219,049
  mutations, and every one was still there after restart.
- `lb doctor` checks the install and `$LADYBIRD_HOME`: server, versions, permissions, TLS,
  shells, fonts, GPU (through the separate `lb-probe` binary), disk, locks, logs and crash
  reports. It is headless and never starts the server. `--fix` applies the safe fixes.
- The server log is JSON lines in `logs/ladybirdd.log`, size-capped and rotated.
- Local crash reports: a panic in `ladybirdd` or the GUI writes a report to
  `$LADYBIRD_HOME/crashes/` (0600) with the version, OS, thread, a scrubbed message and a
  backtrace. Reports never contain environment variables or terminal text, and nothing is sent
  anywhere.

### Rendering
- Text is blended in linear light with a per-luminance contrast boost. Measured against a 4x
  linear-light reference (SSIM, Menlo 13 px): 0.966 to 0.997 for dark text on a light theme and
  0.966 to 0.999 for light on dark at 1x, and 0.986 to 0.9996 at 2x. Dark text was over-inked by
  32 % and light text starved by 18 %; both are now within 8 %.
- UI text uses subpixel pen positions (4 bins): SSIM 0.914 to 0.991 at 1x.
- `font.features` (ss/cv/calt/liga, including contextual alternates) and `font.weight` for
  variable fonts. Display P3 output on P3 displays.
- Images use the real cell size in pixels, and the PTY reports a pixel window size.
- Selected text keeps WCAG contrast (4.5:1 for theme colours, 3:1 for ANSI). This fixes
  Catppuccin Latte and both Solarized themes. Optional `cursor_smooth` (off by default).

### Latency
- Each pane parses on its own thread, and a frame never waits more than 2 ms for a busy pane.
  A keystroke echo in one pane is no longer stuck behind a flood in another. Offscreen, with one
  pane flooded at 90 MB/s and keys every 30 ms (release, 60 Hz frames), key-to-frame p99 went
  from 17.4-176 ms to 1.28-5.16 ms in three of five runs. The other two runs (19.6 and 21.7 ms)
  hit load spikes: the machine was at load 5-8 on 10 cores, so expect higher tails on a loaded
  machine. Throughput did not regress (paced feed 248-273 MiB/s, 164 for 0.2.0).
- Linux: the server waits for child exits with pidfd.

### Terminal fidelity
- Session snapshots now replay exactly for all 37 fuzz repros left open in 0.2.0 and 119 more
  found this round (pending wrap on wrapped rows, wide chars at the last column, tab marks,
  DECAWM-off clusters, regional indicators). The corpus of 194 cases replays in a test. Seven
  cosmetic cases are still open (`fuzz/known/snapshot`).

### Security
- Fixed every open item from `docs/SECURITY.md`:
  - `lb attach` filters what the pane prints through a streaming allowlist (also the initial
    snapshot) and resets the terminal on detach. `--raw` turns it off.
  - Clipboard sync is a per-server policy, `clipboard_sync = off|receive|both` (default
    receive), set with `lb connect --clipboard-sync`.
  - Reading a process's command line on macOS no longer reads its environment.
  - `bash` scripts are no longer made interactive (`bash -i`).
- RUSTSEC-2026-0459: the bundled SQLite (before 3.54.0) came in with the history store. `rusqlite`
  is now 0.41 (SQLite 3.54.1). `cargo audit` reports 0 vulnerabilities.
- `cargo deny`: CC0-1.0 is allowed for `notify`.

### Packaging
- `lb-probe` ships in the macOS app and the Linux tarball.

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
