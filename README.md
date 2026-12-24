<p align="center">
  <img src="assets/png/icon-256.png" width="128" height="128" alt="Ladybird icon">
</p>

<h1 align="center">Ladybird</h1>

<p align="center">
  <b>A fast, native terminal multiplexer for people who run many coding agents at once.</b><br>
  All Rust. GPU rendered. Sessions that outlive the window. A CLI that agents can drive.
</p>

<p align="center">
  <a href="#quickstart">Quickstart</a> &middot;
  <a href="#the-lb-cli">CLI</a> &middot;
  <a href="#program-status-protocol">Status protocol</a> &middot;
  <a href="#configuration">Config</a> &middot;
  <a href="#performance">Performance</a> &middot;
  <a href="#architecture">Architecture</a>
</p>

<p align="center">
  <img src="docs/screenshots/night-sidebar.png" width="860" alt="Ladybird with the sidebar open: panes grouped by needs you, working and done">
</p>

<table>
<tr>
<td width="50%"><img src="docs/screenshots/night-search.png" alt="Scrollback search"></td>
<td width="50%"><img src="docs/screenshots/day-sidebar.png" alt="Ladybird Day theme"></td>
</tr>
<tr>
<td align="center"><sub>Scrollback search</sub></td>
<td align="center"><sub>Ladybird Day</sub></td>
</tr>
</table>

---

## Why

You have Claude Code in one pane, Codex in another, a test watcher, a dev server and two shells.
Ladybird keeps all of them alive in a background server, tells you at a glance which one is
**working**, which one is **waiting on you** and which one is **done**, and lets agents start,
watch and talk to each other through a small CLI.

The window stays quiet: a slim tab bar and your panes. Everything else is one keystroke away.

## Features

<table>
<tr>
<td width="33%" valign="top">

**Persistent sessions**<br>
`ladybirdd` owns every terminal. Close the window, reopen it, attach from another machine
or from a plain terminal with `lb attach`. Layouts, scrollback and agents come back after a
restart or a crash.

</td>
<td width="33%" valign="top">

**Agent aware**<br>
Detects Claude Code, Codex, Gemini and aider. Status dots on tabs, a sidebar grouped by
*needs you / working / done*, and a dock badge when something waits on you; cmd+shift+j goes there. Desktop
notifications are opt-in (`notifications = true`).

</td>
<td width="33%" valign="top">

**Scriptable**<br>
`lb run`, `lb wait`, `lb capture`, `lb send`: everything the GUI does is one JSON-RPC call
away. Agents orchestrate other agents without screen scraping.

</td>
</tr>
<tr>
<td valign="top">

**Fast**<br>
wgpu (Metal) renderer with instanced glyph quads, per-row damage and no busy loops.
Binary frames for terminal data. Zero idle CPU.

</td>
<td valign="top">

**Shell integration**<br>
OSC 133 command blocks (jump between prompts, copy the last output, exact exit codes), OSC 7
cwd, OSC 8 links, OSC 52 clipboard, `file:line:col` links that open in your editor.

</td>
<td valign="top">

**Modern terminal**<br>
Full kitty keyboard protocol, synchronized output (mode 2026), regex scrollback search,
Hangul/CJK and emoji fallback, IME preedit at the cursor. Images through the kitty graphics
protocol, Sixel and iTerm2 inline images ([`docs/graphics.md`](docs/graphics.md)).

</td>
</tr>
<tr>
<td valign="top">

**Remote**<br>
`lb ssh host` opens a tab on any SSH host with a built-in client and strict host keys
([`docs/ssh.md`](docs/ssh.md)). Also TLS with pinned certificates; the GUI shows several
servers side by side, with clipboard sync and file drops.

</td>
<td valign="top">

**Lua config**<br>
One `init.lua`, hot reloaded on save: keybindings, modes, themes, actions with pickers,
event hooks, timers and built-in recipes ([`docs/recipes.md`](docs/recipes.md)).

</td>
<td valign="top">

**Private**<br>
No telemetry, no accounts, no network calls except to servers you configure.

</td>
</tr>
<tr>
<td valign="top">

**For agents**<br>
`lb mcp` is an MCP server for Claude Code, Codex, Gemini CLI and Antigravity. Forked panes
form a session tree, and `lb agent` routes permission prompts ([`docs/mcp.md`](docs/mcp.md)).

</td>
<td valign="top">

**Keyboard first**<br>
A full macOS menu bar, a palette that ranks recent commands, a keyboard-driven settings panel,
resize modes, and light or dark themes that follow the system.

</td>
<td valign="top">

**Cross platform**<br>
macOS first. Linux (Wayland and X11) builds, and FreeBSD and Windows type-check
([`docs/platforms.md`](docs/platforms.md)).

</td>
</tr>
<tr>
<td valign="top">

**Share and record**<br>
`lb share` hands out scoped, expiring read-only or controller tokens for one session or pane,
with presence badges. `lb record` and `lb replay` use asciicast files
([`docs/sharing.md`](docs/sharing.md)).

</td>
<td valign="top">

**Parallel agents**<br>
`lb agent spawn --worktree` gives each agent its own git worktree and branch. `lb plan` runs a
TOML graph of agent and shell tasks that survives restarts ([`docs/plans.md`](docs/plans.md)).
`lb fleet` gives one task to several agents and merges the best result
([`docs/fleet.md`](docs/fleet.md)).

</td>
<td valign="top">

**History and search**<br>
Every command from shell integration is indexed with its directory, exit code and output.
`lb history`, `lb search` across all panes and servers, and a History finder (cmd+y).
cmd+f finds in the pane, cmd+f again in all panes, and Enter goes to the line.

</td>
</tr>
<tr>
<td valign="top">

**Accessible, in two languages**<br>
A screen reader tree through AccessKit with live status announcements. The interface is in
English and Korean and follows the system language.

</td>
<td valign="top">

**Crash safe**<br>
A write-ahead journal: an acknowledged change survives `kill -9`. `lb doctor` checks the
install without starting the server, and crash reports stay on your machine.

</td>
<td valign="top">

**Sharp text**<br>
Linear-light glyph blending, subpixel UI text, OpenType features, variable font weights and
Display P3 output on P3 screens.

</td>
</tr>
<tr>
<td valign="top">

**Web client**<br>
`ladybirdd` serves a small browser client at `/app`, phones included, with mouse, images and
reconnect. A share link opens one session or pane, read-only or with typing
([`docs/web.md`](docs/web.md)).

</td>
<td valign="top">

**Command blocks**<br>
Every command is a block with its exit status and run time. Select, fold, copy, re-run or
search one block, or send its command to an agent.

</td>
<td valign="top">

**Copy mode and quick select**<br>
Move through the scrollback with vi or emacs keys. Quick select labels URLs, paths, hashes and
numbers on screen; type a label to copy or open it.

</td>
</tr>
<tr>
<td valign="top">

**Tested against xterm**<br>
A headless suite of 837 escape-sequence cases scores the emulator against xterm and the DEC
standards ([`docs/conformance.md`](docs/conformance.md)).

</td>
<td valign="top">

**Linux, verified live**<br>
The real app runs under Xvfb in a container on GL and Vulkan software renderers
([`docs/screenshots/linux/`](docs/screenshots/linux/)).

</td>
<td valign="top">

**Easy setup**<br>
`lb init`, shell completion with live pane names, man pages, and `lb theme import` for iTerm2,
Ghostty, kitty and Alacritty themes.

</td>
</tr>
<tr>
<td valign="top">

**Review agent work**<br>
`lb review` lists every agent worktree with its diff size and commits ahead, and the GUI
review overlay shows unified or split diffs ([`docs/plans.md`](docs/plans.md#review)).

</td>
<td valign="top">

**Runbooks**<br>
`lb runbook` runs the shell blocks of a Markdown file step by step, stops at the first failure
and resumes where it stopped ([`docs/runbooks.md`](docs/runbooks.md)).

</td>
<td valign="top">

**Local AI, opt-in**<br>
`lb ask` and `lb explain` send one redacted command block to a model on your own machine.
Off by default, loopback only ([`docs/SECURITY.md`](docs/SECURITY.md#local-ai-lb-ask-lb-explain-explain-last-failure-v05)).

</td>
</tr>
<tr>
<td valign="top">

**Right-to-left and complex scripts**<br>
Hebrew and Arabic in display order, Arabic joining, Indic and Thai shaping, while the grid
stays logical ([`docs/bidi.md`](docs/bidi.md)).

</td>
<td valign="top">

**Animated images**<br>
Kitty animation and relative placements, animated GIFs and one memory budget for all images
([`docs/graphics.md`](docs/graphics.md)).

</td>
<td valign="top">

**Documentation**<br>
[CLI](docs/cli.md), [config](docs/config.md), [MCP](docs/mcp.md), [plans](docs/plans.md),
[fleets](docs/fleet.md), [SSH](docs/ssh.md), [web](docs/web.md), [sharing](docs/sharing.md), [runbooks](docs/runbooks.md),
[bidi](docs/bidi.md), [graphics](docs/graphics.md), [attention](docs/attention.md),
[sessions](docs/sessions.md), [goldens](docs/goldens.md), [speed check](docs/speed.md), [security](docs/SECURITY.md),
[architecture](docs/ARCHITECTURE.md).

</td>
</tr>
<tr>
<td valign="top">

**Agent awareness**<br>
Badges show which panes ask for approval or input, rang the bell or finished; an agents
overview lists them all, and `lb wait --until prompt` waits for one ([`docs/attention.md`](docs/attention.md)).

</td>
<td valign="top">

**Workspaces**<br>
`ladybird.layout()` in init.lua and `lb layout save/load`; panes marked `rerun` start their
command again after a restart or reboot ([`docs/sessions.md`](docs/sessions.md)).

</td>
<td valign="top">

**SSH forwarding**<br>
`lb ssh -L/-R/-A/-J`: port and agent forwarding, multi-hop ProxyJump, reconnects that keep
forwards, and passphrase and host-key prompts inside the window ([`docs/ssh.md`](docs/ssh.md)).

</td>
</tr>
<tr>
<td valign="top">

**Undo a close**<br>
A closed tab, pane or session comes back with cmd+shift+t for a few seconds, its programs still
running ([`docs/sessions.md`](docs/sessions.md#undoing-a-close)).

</td>
<td valign="top">

**Slow connections**<br>
Typed characters show at once on a slow remote pane, underlined until the server confirms them,
and the round-trip time is in view ([`docs/ssh.md`](docs/ssh.md)).

</td>
<td valign="top">

**Small histories**<br>
The older scrollback of a quiet pane is compressed, and search, copy and reattaching still see
every line ([`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md#memory)).

</td>
</tr>
</table>

## Quickstart

macOS 13+ and a stable Rust toolchain:

```sh
git clone git@github.com:omakasekim/Ladybird.git ladybird && cd ladybird
scripts/bundle-macos.sh                      # dist/Ladybird.app (release, ad-hoc signed)
open dist/Ladybird.app
dist/Ladybird.app/Contents/MacOS/lb init     # completion, starter config, theme, health check
```

Linux (x86_64 or aarch64, glibc 2.28+), installed into `~/.local` without sudo:

```sh
packaging/linux/make-tarball.sh              # dist/ladybird-<ver>-<arch>-linux.tar.gz
tar xzf dist/ladybird-*-linux.tar.gz && cd ladybird-*/ && ./install.sh
lb init
```

`lb init` shows the lines it would add to your shell's rc file and asks first. It writes a
commented `~/.ladybird/init.lua` only if you have none, and running it again changes nothing.
Then:

```sh
lb run --label tests -- cargo test           # a new pane; `lb wait <TAB>` completes its name
lb wait tests && lb capture tests
lb theme import ~/Downloads/Night.itermcolors --apply   # also Ghostty, kitty, Alacritty
man lb                                       # or lb <command> --help
```

Other ways to install: `cargo build --release` and run `target/release/ladybird`, or
`scripts/install.sh`, which links `lb` into `~/.local/bin`. A local Homebrew cask and formula are in
[`packaging/homebrew/`](packaging/homebrew/); they are not published. Platform support:
[`docs/platforms.md`](docs/platforms.md).

## The `lb` CLI

`lb` talks to the local server over a Unix socket (or `--server ws://host:7711 --token ...`).
Inside a Ladybird pane `$LADYBIRD_PANE` is set, so commands without a target act on the
current pane. Every command takes `--json`. `lb` starts `ladybirdd` when it is not running
(set `LADYBIRD_NO_AUTOSTART=1` to fail instead). Full reference: [`docs/cli.md`](docs/cli.md).

```sh
lb ls                                        # sessions, tabs, panes and their status
lb run --label tests --split below -- cargo test
lb wait tests                                # exits with the command's exit code
lb capture tests -n 40                       # the last 40 lines of a pane
lb capture shell --last-block                # a shell pane: just the last command's output
lb send repl 'print(42)\n'                   # type into a pane (\n \e \x03 ... understood)
lb diff shell                                # a shell pane: the unified diff its last command printed
lb status waiting --reason "need a decision" # report your own status
lb notify "Build failed" "see pane tests"    # activity list; desktop too if notifications = true
lb attach tests                              # TTY attach in any terminal; ctrl+\ detaches
lb history --failed --here                   # commands that failed in this directory
lb search 'panicked at'                      # regex over every pane's scrollback
lb doctor                                    # check the install and $LADYBIRD_HOME
lb open src/main.rs:42:9                     # open_handler, else a GUI editor in $VISUAL/$EDITOR, else the default app
lb events --kind pane.status                 # JSON lines, for scripts
lb do deploy.lua                             # run a Lua script in the server
lb api                                       # every API method, self-documented
lb call pane.split '{"target":"tests","direction":"right"}'
```

Agents that coordinate through Ladybird: see [`skills/ladybird/SKILL.md`](skills/ladybird/SKILL.md),
a ready-made skill for Claude Code, Codex and Antigravity.

```sh
lb run --label worker --split right -- claude
lb send worker 'Fix the flaky test in tests/net.rs. When done run: lb status done' --enter
lb wait worker --timeout 1800 && lb capture worker -n 40
```

## Program Status Protocol

Any program can tell Ladybird what it is doing by printing an OSC sequence. No library needed.

```sh
printf '\033]7711;status=working;reason=indexing\007'
printf '\033]7711;status=waiting;reason=approve the migration?\007'
printf '\033]7711;status=done\007'                      # also: failed, idle
printf '\033]7711;resume=claude --continue\007'         # how to restart me after a restore
printf '\033]7711;label=indexer\007'
```

`resume=` is accepted only when it names the program running in that pane. A shell can't set one, and
neither can programs that relay other text, such as `ssh`, `curl` or `cat`.

Programs that do not speak it still get sensible status: output means *working*, a bell or a
permission prompt means *waiting*, quiet after work means *done*, a non-zero exit means *failed*.

## Configuration

`~/.ladybird/init.lua` is reloaded automatically on save. Errors appear in a small toast
with the file and line, and the last good config stays active. Changes made in the Settings panel
go to `~/.ladybird/settings.lua`, which loads after `init.lua`. Ladybird never rewrites your
`init.lua`.

```lua
local lb = ladybird
lb.set { theme = "Ladybird Night", font = { family = "JetBrains Mono", size = 13 } }

lb.bind("cmd+d", "split.right")
lb.bind("cmd+shift+d", "split.below")
lb.bind("ctrl+a r", "mode.enter", { name = "resize" })
lb.mode("resize", {
  { "left", "pane.resize.left" }, { "right", "pane.resize.right" }, { "escape", "mode.exit" },
})

lb.action("deploy", "Run deploy in a split", function(ctx)
  local env = lb.ui.pick { title = "Environment", items = { "staging", "production" } }
  if env then lb.run { command = "make deploy ENV=" .. env, split = "below", label = "deploy" } end
end)

lb.on("pane.status", function(ev)
  if ev.status.state == "failed" then lb.notify { title = "Failed", body = ev.pane } end
end)

lb.resume_rule("claude", { "claude", "--continue" })
```

```sh
lb config check                  # offline: errors with file:line, "did you mean" for typos
lb config set font.size 14       # writes settings.lua and reloads
lb config docs                   # the full reference, also in docs/config.md
```

Every setting, action and default key is listed in [`docs/config.md`](docs/config.md), which is
generated from the code.

There is no plugin runtime. Customization is Lua config plus the `lb` CLI and shell hooks,
nothing else: no embedded Node, Python or WASM host, no extension marketplace.

## Performance

Measured on an M4 MacBook Air (macOS 27.2) with the same scripts for every product.
Median of n runs; lower is better. **Bold** marks the best in each row.

| | Ladybird 0.1.0 | Ghostty 1.4.0 | Rex 1.0.1 |
|---|---|---|---|
| Launch to window | **0.216 s** | 0.323 s | 0.314 s |
| Launch to live shell | **0.248 s** | 0.275 s | 0.662 s |
| Memory, 1 pane (`phys_footprint`) | **56 MiB** | 156 MiB | 135-142 MiB |
| Memory, 10 panes | **153 MiB** | 246-258 MiB | 169-174 MiB |
| Idle CPU, 1 pane | **0.03 %** | 0.37-0.47 % | 0.87-1.00 % |
| Idle CPU, 10 panes | 1.00 % | **0.20-0.27 %** | 0.97-1.00 % |
| `cat` 100 MiB in a visible pane | 0.986 s | 0.718 s | **0.658 s** |
| `yes \| head -c 500M \| cat` | 11.3 s | **10.2 s** | 13.3 s |
| Key to frame (60 Hz display) | 13.6 ms | **12.9 ms** | 13.4 ms |

The server on its own, with no window attached, drains the same 100 MiB in 0.635 s and 500 MB of
`yes` in 5.6 s. Throughput in a visible pane and idle CPU with many panes are still behind
Ghostty.

These numbers were taken before two later changes: the emulator's plain-text fast path
(2.2x faster parsing on the mixed corpus, 2.4-3.3x on ASCII; see `docs/agents/G-fastpath.md`)
and the GUI's idle-timer fix. The end-to-end table above was not re-measured after them, so treat
the throughput and idle rows as the last measured values; they have not been re-checked. Method, machine load, raw data and what was not measured:
[`bench/RESULTS.md`](bench/RESULTS.md).

### 0.2.0 changes

Measured for 0.2.0 (see [`docs/agents/perf-v2.md`](docs/agents/perf-v2.md)); the end-to-end
table above was not re-run.

- Server threads with 50 panes: 206 → 11.
- 6 flooding panes: 16.3-17.2 → 13.4-13.9 s CPU.
- Offscreen GUI paced feed: 164 MiB/s, so rendering is not the bottleneck.
- Warm GPU init: 8-9 → 1.3-2.3 ms.

### 0.3.0 changes

Measured for 0.3.0 (see `docs/agents/*-v3.md`); the end-to-end table above was not re-run.

- Key to frame with another pane flooding at 90 MB/s (offscreen, p99): 17.4-176 → 1.3-5.2 ms in
  three of five runs, about 20 ms in the two runs that hit load spikes on a loaded machine.
- Text against a linear-light reference (SSIM, 1x): 0.966 → 0.997-0.999.
- Crash test: 540 kill -9 rounds, all 219,049 acknowledged changes kept.
- History, 100k commands: most queries 0.2-2.7 ms, full scans 18-19 ms.

### 0.4.0 changes

Measured for 0.4.0 (see `docs/agents/*-v4.md`); the end-to-end table above was not re-run.

- Per-pane flow control, key to frame with an unpaced flood in another pane (latency bench,
  p99): 172-549 → 7.8-37 ms. With a real `ladybirdd` end to end there is no measurable change.
- Idle server wakeups in 4 s: 2-4 → 0 with no panes, 5-6 → 1 with one pane.
- `lb` binary: 7.0 → 6.2 MB (opt-level "s").
- Cold scrollback (compressed history) was opt-in: it still slowed feeding by 17-30%. 0.7.0
  replaces it.

### 0.5.0 changes

Measured for 0.5.0 (see `docs/agents/*-v5.md`); the end-to-end table above was not re-run.

- Bidi on Latin text, full 120x40 screen build (offscreen, min of 3x300): 0.144 ms with bidi
  off, 0.147 ms with it on. A screen of RTL and Arabic text takes 0.694 ms.
- Web client: 112,627 B gzipped (was 75,071 B), with mouse, images and the PWA shell added.

### 0.6.0 changes

Measured for 0.6.0 (see `docs/agents/*-v6.md`); the end-to-end table above was not re-run.

- Attention tracking on the feed path: 0.03 % of a parse turn at 64 KiB chunks, 0.17 % at
  4 KiB (release, in-loop timing).
- 42 golden-image scenes render and compare offscreen in about 4 s; the real-browser web
  suite runs 90 checks in about 4 minutes.
- Web client: 113,122 B gzipped (was 112,627 B).

### 0.7.0 changes

Measured for 0.7.0 (see `docs/agents/*-v7.md`); the end-to-end table above was not re-run.

- Memory of `ladybirdd`, 80x24 panes with 10,000 lines each (physical footprint, median of 5): 1 pane
  26.5 → 5.2 MiB, 20 panes 410 → 36 MiB, 100 panes 2018 → 168 MiB. RSS hardly moves, since macOS leaves
  freed pages in it. Compression runs when a pane is quiet; feeding costs the same with it on and off
  (2.27 and 2.24 ms/MB), and the first 8 MB after a pause cost 7 ms more. docs/ARCHITECTURE.md
  "Memory".
- The same 20 panes on Linux (Debian 13 container, aarch64, PSS, median of 5): 390 MiB without compression,
  38 MiB with it. RSS falls with it there (394 → 42 MiB).

## Architecture

```
            +-------------------+      +------------------+      +-----------------+
            |  ladybird (GUI)   |      |   lb (CLI)       |      |  remote client  |
            |  winit + wgpu     |      |   sync, no async |      | ladybird or lb  |
            +---------+---------+      +--------+---------+      +--------+--------+
                      |  Unix socket: J (JSON) / B (binary) frames         | WebSocket + token
                      +----------------------+------------------------------+
                                             |
                                   +---------v----------+
                                   |     ladybirdd      |  sessions, tabs, layouts
                                   |  PTYs, lb-term,    |  status + agent detection
                                   |  Lua (init.lua)    |  persistence, scrollback
                                   +---------+----------+
                                             |
                               ~/.ladybird/  state.json  scrollback/  uploads/
```

| Crate | Role |
|---|---|
| `lb-proto` | Wire types and framing shared by everything |
| `lb-term` | Terminal emulation, scrollback, OSC 7/8/52/133/7711, status heuristics |
| `lb-config` | Lua config, keybindings, modes, actions, themes |
| `lb-server` | `ladybirdd`: PTYs, model, persistence, sockets, events |
| `lb-gui` | `ladybird`: the native window, renderer and chrome |
| `lb-cli` | `lb`, including `lb mcp` and `lb agent` |
| `lb-remote` | TLS pins, the server registry, the native SSH client and SSH tunnels |
| `lb-web` | The browser client (WASM) served at `/app` |
| `lb-ai` | Opt-in client for a local model (`lb ask`, `lb explain`) |
| `lb-common` | Small helpers shared by the binaries (contrast, crash reports, runbook parser) |
| `fuzz` | Mutation fuzz targets for the parsers and protocol (`lbfuzz`) |

The full protocol is in [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).

## Privacy

Ladybird sends nothing anywhere. There is no telemetry, no crash reporting, no update check
and no account. The server listens on a Unix socket (mode 0600) and on `127.0.0.1`; listening
on other interfaces is opt-in and always requires the token in `~/.ladybird/server.json`.
Local AI is off by default and, when on, talks only to a model on `127.0.0.1` unless you allow
another endpoint.

## License

[MITNC-1.0](LICENSE) (MIT + No Claude): the MIT license with one more condition. Nobody may give
Ladybird's source code to Claude, or use it to train Claude. Running Claude Code inside Ladybird is
fine. Because of that condition this is not an open source license as the OSI defines it.

Ladybird includes third-party software under its own licenses:
[`THIRD-PARTY-NOTICES.txt`](THIRD-PARTY-NOTICES.txt), also inside the app and the Linux tarballs.
