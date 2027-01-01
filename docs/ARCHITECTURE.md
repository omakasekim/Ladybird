# Ladybird architecture

Ladybird is a fast, native (all-Rust) GUI terminal multiplexer for people who run many coding agents and shells at once.
A long-lived server owns every terminal; GUI windows, browsers and the `lb` CLI are thin clients
that attach, detach and reattach without killing anything.

This file is the contract between the parts: what the server, the window, `lb` and the browser client
rely on. A change to the protocol is made here first and noted in `docs/CONTRACT-CHANGES.md` (one line:
what and why). Which version knows what, up to 0.7: `docs/contract-history.md`.

## Parts

| Path | What |
|---|---|
| `crates/lb-proto` | Shared protocol types (serde). Pure data, no I/O. |
| `crates/lb-server` | `ladybirdd`: PTYs, model, persistence, sockets, events |
| `crates/lb-term` | Terminal state per pane: emulator, scrollback, OSC/status parsing, agent detection |
| `crates/lb-config` | Lua config (`init.lua`), keybindings, key modes, actions, themes list |
| `crates/lb-gui` | `ladybird`, the window. Core: `app.rs main.rs model.rs ui.rs render/ term/ layout/ net/ input/` (wgpu renderer, terminal view, input, layout tree, connections, keybinding engine). Chrome: `chrome/ theme/` (tab bar, sidebar, picker, palette, activity, settings, themes) |
| `crates/lb-cli` | `lb`, with `lb mcp` and `lb agent` |
| `crates/lb-common` | Small pure helpers shared by the binaries: WCAG contrast, crash reports, timestamps, private dirs, atomic writes, SHA-256, git worktrees, the Markdown runbook parser. No Lua. |
| `crates/lb-remote` | Remote servers: `servers.json` registry, URLs, TLS pinning (`known_servers.json`), SSH transport and client, port forwarding |
| `crates/lb-web` | Browser client (WASM), served by the server at `/app` (docs/web.md) |
| `crates/lb-ai` | Client for a language model on this computer (`lb ask`, `lb explain`) |
| `fuzz/`, `tests/conformance/`, `tests/goldens/`, `tests/e2e/` | Fuzz targets and corpora, the terminal conformance suite (docs/conformance.md), images of the window (docs/goldens.md), end-to-end tests |
| `bench/`, `scripts/`, `packaging/`, `assets/`, `skills/` | Benchmarks, build and release scripts, the app bundle and the Linux archives, the icon, the skill for agents |

## Runtime layout

- Data dir: `$LADYBIRD_HOME`, default `~/.ladybird/`.
  - `server.json`: `{ "pid", "port", "token", "socket", "version" }`, written by the server at start (mode 0600).
  - `ladybird.sock`: Unix socket (newline-delimited JSON, same messages as WebSocket text frames).
  - `state.json`: model snapshot (sessions, tabs, layouts, pane metadata); `state.journal`: write-ahead log since the snapshot.
  - `backups/<version>/`: the state as a server of that version left it (docs/sessions.md).
  - `scrollback/<pane-id>.bin`: a snapshot of each pane: its screen, scrollback and modes (see "Snapshots").
  - `uploads/`: files dropped into the GUI.
  - `init.lua`: user config (optional). `settings.lua`: overrides written by the GUI and `config.set`. `themes/*.json`: user themes (optional).
  - (v0.2+) `logs/ladybirdd.log` (rotated JSON lines), `crashes/` (local crash reports, `lb doctor`), `tls/` (self-signed cert for wss),
    `history.db` (command history, 0600), `shares.json` (share tokens), `servers.json` / `known_servers.json` (remote servers, pinned certs),
    `plans/` (`lb plan` state), `push.json` (v2.4: devices that get alerts, and the key for them, 0600), `trusted.json` (trust-on-first-use for per-repo `.ladybird.lua` / `ladybird.toml`), `shell/` (shell integration snippets).
- Server listens on `127.0.0.1:<port>` (default 7711, `--port`, 0 = pick) for HTTP + WebSocket (remote clients).
  - `GET /ws?token=<token>` WebSocket. Wrong or missing token: HTTP 401. (v0.4) The token may also come as
    `Authorization: Bearer` or, for browsers, as the subprotocol `lb.token.<token>` next to `ladybird`.
    (v0.8) Our own clients send `Authorization: Bearer`; `?token=` is refused on a proxied name.
  - (v0.8) On loopback, `Host` is this computer or an https name of a reverse proxy the owner allowed:
    `share.hosts`, `share.host_add { host }` (`name[:port][/path]`), `share.host_remove { host }` (owner only; `web-hosts.json`, 0600).
    Forwarding headers are only ever a reason to refuse. docs/web.md "Behind a reverse proxy".
  - (v0.4) `GET /app`, `/app/<asset>`: the embedded web client (docs/web.md), strict CSP, cargo feature `web`.
  - `GET /health` → `{"ok":true,"version":"0.4.0"}` (no token).
  - `--listen 0.0.0.0` is opt-in (for phones on the LAN / Tailscale); token always required.
- The Unix socket needs no token (file mode 0600 protects it).

## Wire protocol

Two kinds of frames share one connection:
- **Control** messages are JSON objects. WebSocket: a text frame. Unix socket: frame type `J`.
- **Terminal data** is binary, never JSON/base64, for speed. WebSocket: a binary frame. Unix socket: frame type `B`.
  Binary payload: `u8 kind` (1 = pane output server→client, 2 = pane input client→server),
  `u32 LE pane number` (the numeric part of `p17`), then raw bytes.
- Unix socket framing: `u8 type ('J'|'B')`, `u32 LE length`, payload. Local GUI and `lb` use the socket.
- `pane.output` events and `pane.input` with `data_b64` exist for JSON-only clients and tests, but the GUI
  uses binary frames: once a connection sends a binary frame or calls `conn.binary {}`, output for its
  attached panes arrives as binary frames instead of `pane.output` events.
- Per-pane flow control (optional, additive): a client calls `conn.flow {"window": n}` (the server clamps
  it to 64 KiB..16 MiB, default 2 MiB, and answers `{"window": granted}`; older servers answer an unknown-method
  error and the client stays in the legacy mode). From then on each pane has at most `window` output bytes in
  flight (sent or queued, not acked). The client acks consumed bytes with binary kind 5
  `u8 5, u32 LE pane, u32 LE bytes`, counting the payloads of kind 1 output and kind 3 snapshot frames after
  their 5-byte header (decoded `pane.output`/`pane.resync` bytes for JSON clients). Output past the window
  waits in that pane's server-side hold, so it never delays control messages or other panes; a hold past
  its limit is dropped and the pane resyncs from a snapshot.
  Acks for unknown panes or beyond what is in flight are clamped. Clients that never call `conn.flow` see no
  change. The GUI acks when a pane's parser has consumed the bytes (`LB_FLOW=0` turns it off,
  `LB_FLOW_WINDOW` sets the window).
  - (v1.0) What is in flight or held is shown before the answer to ctrl+c. So the server measures by the
    acks how much a client takes in a second, over at least 250 ms and only while output waits for it, and
    keeps the window (64 KiB up to the one granted) and the hold (64 KiB to 4 MiB) to about that. A
    snapshot counts as in flight, waits until at most half the window is, and comes at most every 0.5 s.
    A client may ack as late as it likes: after 5 s without an ack it gets its whole window.
  - (v1.0) `conn.flow {"window": n, "lines": m}`: resync snapshots with at most `m` lines of history, and
    with fewer on a slow link, so that one takes about half a second. When older lines were left out, the
    snapshot ends in `OSC 7711 ; has=<letters> ST` with an `h` among the letters; `pane.attach` gets them.
    The page asks for 5,000 lines, `lb attach` on the server's computer for none: its terminal has its own history.
  - (v1.0) A snapshot is made on a thread of its own. Neither the I/O loop nor a runtime thread waits for it:
    output that comes meanwhile is sent right after it (`PaneRt::packed`, `FeedQ::send_rest`).
- Compressed snapshots (optional, additive, v0.8): after `conn.binary {"deflate": true}` snapshots from 4 KiB
  on come as raw deflate: resyncs as binary kind 6 (`u8 6, u32 LE pane, deflate`) instead of kind 3, and
  `pane.attach` answers `snapshot_z_b64` instead of `snapshot_b64`. Acks count the compressed bytes.
- Numbered lines (optional, additive): after `conn.binary {"lines": true}`, if the answer says `"lines": true` as well, a
  client starts with the end of a pane, asks for older lines when it needs them, and when it comes back it gets only
  what is new. That is how the window shows the panes of another computer. Of a pane of its own computer it takes 20,000 lines at
  once, and asks for older ones.
  - Binary kind 7: `u8 7, u32 LE pane, u64 LE re, i64 LE first, i64 LE oldest, u16 LE cols, u16 LE rows, u8 flags`, then a
    snapshot. `first` is the number of its first line, `oldest` that of the oldest line the server has. Flag 1: the snapshot
    is compressed (raw deflate). Flag 2: it goes on in the next frame of this kind for the pane, since no frame has more
    than 4 MiB of it. `re` is the id of the request it belongs to, whose answer follows; with 0 the pane starts anew,
    because the client was behind (instead of kinds 3 and 6). All these are acked with the bytes that came, but
    not the answers to `pane.lines`, and not an attach that names neither `lines` nor `bytes`.
  - `pane.attach { target, lines?, bytes?, held? }` then answers with `first_line` and `oldest_line` instead of a snapshot.
    `held` describes what the client still has of the pane, with checksums (`lb-term/src/older.rs`): the snapshot starts below the
    lines that are the same here, and `kept` says which ones they are. That works after a restart of the server too.
  - `pane.lines { target, place, lines, bytes? }` → `{ line, first_line, oldest_line, cols, blocks }`, after a frame with at most
    `lines` lines above `place`, the oldest lines that the client has. `line` is the number of that place here, or null: there
    are no such lines any more, or they are wrapped at another width (`cols`).
  - Numbers stay with their lines while the pane keeps its width. A client must not rely on them across a resize or a
    restart: the checksums decide. After a resize `pane.lines` with `lines: 0` tells the new number of a place, without a frame.
  - `lb attach` and `lb ssh` use them for a server on another computer and for a terminal that is far away
    (`crates/lb-cli/src/attach.rs`). The terminal gets the screen, then the history that comes in a moment and the screen once more below
    it. As long as there is a way back after a break, the pane is also kept in a terminal of `lb`'s own, which knows what to say in `held`.
    Output counts as shown (acks) when the terminal has answered a question behind it: bytes written to an `ssh` are far from shown.
  - A first snapshot has at most 4 MiB of history, whatever was asked for. For clients without numbered lines it is what fits in a
    frame (`MAX_FRAME`, 16 MiB), if need be without its images. Any other answer that would be larger is an error.

Request: `{"id": 7, "method": "pane.split", "params": {...}}`
Response: `{"id": 7, "result": {...}}` or `{"id": 7, "error": {"code": "not_found", "message": "..."}}`
Event (server push, only after `events.subscribe`): `{"event": "pane.status", "data": {...}}`

Error codes: `bad_request`, `not_found`, `unauthorized`, `conflict`, `internal`.

IDs are strings: sessions `s1`, tabs `t1`, panes `p1` (monotonic, never reused, persisted).
`target` params accept a pane id or a pane **label** (labels are unique per server when set).

### Model (as returned by `state.get` and inside events)

```jsonc
Session { "id": "s1", "name": "main", "tabs": [Tab], "active_tab": "t1", "created_at": 1734850000 }
Tab     { "id": "t1", "title": "agents", "layout": Node, "active_pane": "p1", "zoomed": null | "p2" }
Node    = { "pane": "p1" }
        | { "split": "row" | "column", "ratios": [0.5, 0.5], "children": [Node, Node, ...] }
        // "row" = children side by side (left→right); "column" = stacked (top→bottom). ratios sum to 1.
Pane    { "id": "p1", "label": null | "tests", "title": "zsh", "cwd": "/Users/x/proj",
          "command": ["zsh","-l"], "pid": 1234 | null, "cols": 120, "rows": 32,
          "status": Status, "agent": null | "claude" | "codex" | "gemini" | "aider" | "other",
          "exit_code": null | 0, "resume": null | ["claude","--continue"], "created_at": 1734850000 }
Status  { "state": "idle" | "working" | "waiting" | "done" | "failed",
          "reason": null | "string", "since": 1734850000, "source": "protocol" | "heuristic" | "exit" }
```

### Methods

Introspection
- `api.list` → `{ "methods": [{ "name", "summary", "params": {...json-schema-ish...} }] }` (self-documenting; CLI `lb api`).
- `server.info` → `{ "version", "pid", "hostname", "home", "started_at", "uptime_s" }`.
- `state.get` → `{ "sessions": [Session], "panes": { "p1": Pane, ... }, "now": unix_s }`. `now` (0.9) is the server's clock, the one the
  `since` times are from. When that clock is set, the server moves them along.

Sessions / tabs
- `session.create { name?, cwd?, command?, env? }` → `{ session: Session, pane: Pane }` (one tab, one pane).
- `session.rename { session, name }`, `session.kill { session }`.
- `tab.create { session, title?, cwd?, command?, env? }` → `{ tab: Tab, pane: Pane }`.
- `tab.rename { tab, title }`, `tab.close { tab }`, `tab.focus { tab }`, `tab.move { tab, index }`.

Panes
- `pane.split { target, direction: "right"|"left"|"below"|"above", cwd?, command?, label?, ratio? }` → `{ pane }`.
  cwd defaults to the target pane's current cwd (tracked via OSC 7 or the process cwd).
- `pane.swap { target, direction: "left"|"right"|"up"|"down" }` (0.9) → `{ moved, with? }`: the pane and its neighbour trade places.
- `pane.close { target }`, `pane.focus { target }`, `pane.zoom { target, on? }` (toggle when `on` absent).
- `pane.resize_split { target, direction, amount }` (amount = fraction, e.g. 0.05).
- `pane.set_ratios { tab, path: [int], ratios: [..] }` (drag handles; path indexes into the layout tree).
- `pane.label { target, label|null }`.
- `pane.resize { target, cols, rows }` (client viewport; server resizes PTY; last writer wins).
- `pane.input { target, data }` (UTF-8 string) or `{ target, data_b64 }`.
- `pane.attach { target, lines?, bytes? }` → `{ pane: Pane, snapshot_b64 }`. snapshot = bytes that, written into a fresh
  terminal of the same size, reproduce scrollback + current screen + cursor (lb-term `snapshot()`;
  exact with `feed_snapshot()`, see "Snapshots").
  After attach the client receives `pane.output` events for that pane. Attach is per-connection.
  (v1.0) `lines`: the most history the snapshot has; `bytes`: history that would make it larger (compressed, if
  the client asked for that) is left out. A client that names either acks the base64 text like output if it uses
  flow control, and gets output that the server has not parsed yet, if that is much, with a resync right after.
  The result also carries `cell_px: [w, h]`, the cell size the pane's images are measured in
  (docs/graphics.md "Sizing"; the web client uses it).
  With numbered lines (see "Wire protocol") the snapshot comes in binary and may be only what is new.
- `pane.lines { target, place, lines, bytes? }`: older lines for a client with numbered lines.
- `pane.detach { target }`.
- `pane.capture { target, scrollback?: bool, lines?: int }` → `{ text }` (plain text, no escapes).
- `pane.restart { target }` (respawn command in same pane, keeps scrollback, writes a dim separator line). An agent that
  was started with a conversation keeps the one it has.
- `pane.fork { target, direction? }` → `{ pane }`: new split in the same folder. An agent gets a copy of the pane's
  conversation if it can make one (Claude Code, Codex), else a new one; any other program runs again.

Run / automation (what agents and scripts use)
- `run { command: [..] | "shell string", label?, cwd?, session?, split?: direction|"tab", env?: {} }` → `{ pane }`.
  Without session/split: new tab in the active session. `split` splits the active pane of that session.
- `wait { target, timeout_s? }` → `{ exit_code, status }`, resolves when the pane's process exits
  (or status becomes done/failed). Timeout → error `conflict` "timeout". `exit_code` is the program's own, or 128 and
  the number of the signal that ended it, or -1 when nobody could see how it ended.
- `status.set { target, state, reason? }` (manual override, source "protocol").
- `notify { target?, title, body }` → broadcast `notify` event (GUI shows a native notification).

Events
- `events.subscribe { kinds?: [..], session? }` → `{}`; subsequent events are pushed on this connection.
- Kinds: `state.changed` (data: full `state.get` result; sent after any model change, coalesced ≤ 20/s),
  `pane.output` `{pane, data_b64}` (only for attached panes, regardless of subscribe),
  `pane.status` `{pane, status, previous}`, `pane.title` `{pane, title}`, `pane.cwd` `{pane, cwd}`,
  `pane.exited` `{pane, exit_code}`, `pane.bell` `{pane}`, `notify` `{pane?, title, body}`,
  `clipboard` `{text, origin_host}`, `config.changed` `{}`.

Config / UI
- `config.get` → `{ keymap: [Binding], modes: { name: [Binding] }, actions: [{name, description}],
  theme: string, font: {family, size}, settings: {...} }`.
  `Binding { keys: "cmd+d" | "ctrl+a d" (sequence, space-separated), action: string, args?: {} }`.
- `config.reload` → `{ ok, error? }` (re-reads init.lua; emits `config.changed`).
- `action.run { name, args?, context: { session?, tab?, pane? } }` → `{ result? }`.
  Built-in action names (GUI implements these locally; server returns `{ "builtin": true }` for them):
  `split.right split.below split.left split.above pane.close pane.zoom pane.focus.left/right/up/down
  pane.resize.left/right/up/down tab.new tab.close tab.next tab.prev tab.goto(index, -1 = last)
  tab.rename session.new session.rename session.close session.picker close.undo layouts.open(name?)
  layouts.save config.edit server.log app.quit palette.open activity.toggle sidebar.toggle settings.open
  mode.enter(name) mode.exit copy paste font.bigger font.smaller font.reset pane.fork pane.restart
  clear search.open history.open config.reload context.copy context.send copy_mode.open hints.open
  hints.select block.prev block.next block.goto(id) block.select block.menu block.copy_output
  block.copy_last_output block.copy_command block.copy_block block.rerun block.search block.fold
  block.unfold_all block.pager block.send ai.explain review.open runbook.open domain.pick`.
  Custom actions are Lua functions defined with `ladybird.action(name, desc, fn)` and run in the server.
- Lua → GUI prompts: a running Lua action may call `ladybird.ui.pick{title, items}` / `ladybird.ui.input{title, placeholder}`.
  Server sends event `ui.request {request_id, kind:"pick"|"input", title, items?, placeholder?}` to the
  connection that ran the action; client answers with method `ui.respond {request_id, value|null}`.
- `clipboard.set { text }` → broadcasts `clipboard` event to all connections (GUI syncs across servers).
- `fs.upload { name, data_b64 }` → `{ path }` (saved under uploads/, unique name). GUI then pastes the
  shell-quoted path into the pane.
- `themes.list` → `{ themes: [{name, ...Theme}] }` (built-ins + user `themes/*.json`; see Theme below).

Added in v0.2 to v0.4 (parameters: `lb api <method>`, which reads the server's `api.list`)
- Server: `server.stop`, `config.set { key, value }`, `lua.exec { code }` → `{ result }`
  (used by `lb do`; not listed by `api.list`), `config.error { message }` (Lua host → server log; internal, not listed).
- Panes: `pane.clear { target }`, `pane.feed { target, data|data_b64, flush? }`,
  `pane.tap { target, on? }`, `pane.reveal { target, line }`.
- Sessions: `session.tree { session? }`, `session.export { session?, scrollback? }`, `session.import { doc, name?, into?, run? }`.
- Sharing and presence: `share.create`, `share.list`, `share.revoke`, `presence.set`, `presence.list` (docs/sharing.md).
- TCP forwarding: `tcp.forward { channel, port, host? }`, `tcp.close { channel }` (binary kind 4).
- History and search: `history.search`, `history.get`, `history.delete`, `history.prune`, `history.stats`,
  `history.private { target, on? }`, `search.scrollback { pattern, ... }`. With `per_pane: n` (0.9): the newest
  `n` matches of each pane, and `counts: { pane: total }`. Each match has `span: [from, to]`, bytes in `text`.

Added in v0.5
- Local AI: `ai.context { target?, block?: "last"|"last_failed"|id, lines?, question? }` →
  `{ pane, block, command, exit_code, cwd, output, omitted_lines, redactions, question? }`: one command
  block, secret-redacted with history's patterns, for a local model (`lb ask`, `lb explain`, the GUI's
  `ai.explain`). Refuses private panes and space-prefixed commands with `conflict`. The server never
  talks to a model itself.
- `pane.attach` results gain `cell_px` (above). Native SSH domains, `lb review` and runbooks add no
  server methods: they are client-side (docs/ssh.md, docs/plans.md "Review", docs/runbooks.md).
- `api.list` deliberately leaves out `lua.exec` (only `lb do` uses it, and it runs arbitrary Lua) and
  `config.error` (the Lua host's internal log line). Both stay callable; the list is what agents and
  `lb api` should discover.

Added in v0.6
- Agent awareness (docs/attention.md): every `Pane` gains `attention { need?: "approval"|"input"|"stalled"|"bell"|"prompt",
  since, unread, bell, finished? }` (additive, omitted when empty). `attention.list { agents?, needs? }` →
  `{ panes: [{ pane, label, title, agent, state, reason, since, elapsed_s, attention, exit_code, last_line, cwd,
  session, tab }] }`;
  a pane that asks something has `ask { id, wording, lines, begins?, choices, text, enter, secret, cut? }` once its screen has settled (until then `drawing: true`, with `low: true` while the pane is too low for all of it, and `answered: true` after an answer), and `attention.answer { target, ask,
  choice | text | enter }` (v0.9) types the answer if it still asks the same.
  `attention.ack { target }` clears unread/bell/finished. `wait` gains `until: "done"|"exit"|"idle"|"prompt"` and
  `fresh` (only a command that ends after the call counts) and its result gains `attention`. New event
  `pane.attention { pane, attention }`. Desktop notifications (GUI and the server's fallback) need `notifications = true`.
- Workspaces (docs/sessions.md): `layout.list`, `layout.get { name }`, `layout.save { name, session?, force? }`,
  `layout.load { name, session_name?, run?, new? }`, `layout.delete { name }`. `state.json` gains `schema: 2` and a
  per-pane `restore` map (`rerun`, pinned title); the journal's meta op carries the same as pairs. Panes marked
  `rerun` start their command again on restore, with env looked up again in init.lua.
- SSH (docs/ssh.md): port forwarding (`-L`/`-R`, re-established on reconnect), opt-in agent forwarding,
  multi-hop ProxyJump and the GUI's in-window passphrase/host-key prompt are all client-side (lb-remote, lb-cli,
  lb-gui); `servers.json` SSH entries gain `jump`, `local_forwards`, `remote_forwards`, `forward_agent` (additive).
- Internals: `api.rs` `call` dispatches to method groups (a new method needs a name in `call` and an arm in its
  group; a test checks every `api.list` method is routed). `lb_common::open` is the one open-file/URL policy for
  the GUI and `lb open`. lb-web includes lb-term's `emoji.rs` instead of its own grapheme tables.
- Tests: golden images of the GUI rendered offscreen (`tests/goldens/macos/`, docs/goldens.md) and a real-browser
  suite for the web client (`scripts/web-e2e.sh`, headless Chrome over the DevTools protocol).

Added in v0.7
- Fleets (docs/fleet.md; `lb-server/src/fleet/`): `fleet.run`, `fleet.list`, `fleet.get`, `fleet.compare`, `fleet.pick`,
  `fleet.stop`, `fleet.clean`, and the event `fleet.changed { fleet }`. State in `fleets/<id>.json`. Owner only. `lb fleet`,
  the `fleet_*` MCP tools and the panel (`chrome/fleet.rs`, `app/fleet.rs`) are clients of these.
- Git worktrees: `lb_common::worktree` is the one place that runs git for `lb agent spawn|finish`, plans, `lb review` and
  fleets.
- (v0.8) `fleet.diff { fleet?, attempt, files?, context?, max_bytes? }` answers `{ fleet, attempt, base, diff, truncated,
  bytes }`: what an attempt changed, for the review of a fleet on another machine (`review/source.rs`).
- Undo of a close (`closed.rs`): `pane.close`, `tab.close` and `session.kill` take `undo_s` and answer `{ undo, undo_s }`;
  `close.undo { undo? }` brings the panes back. `layout.rename { name, to }`.
- Errors that last: `server.info` has `save_error` while the disk refuses writes. `server.json` has `listen`, the address
  the server listens on.
- A pane's status and attention reach the model through `Server::publish` only, in the order they were worked out
  (`PaneInner::stamp`), so a late parse turn cannot undo an exit.
- `run` takes `focus: false` (open without moving the session's active tab and pane), and refuses a `cwd` in a worktree
  that is gone.

### Theme JSON
`{ "name", "appearance": "dark"|"light", "background", "foreground", "cursor", "selection",
   "ansi": [16 hex colors], "ui": { "accent", "sidebar", "border", "muted", "working", "waiting", "done", "failed" } }`

## What programs say about themselves (OSC 7501, OSC 7711)

`lb-term/src/report.rs` reads OSC 7501, the Program Status Protocol that Claude Code and others use in every terminal
(docs/attention.md, "What a program says about itself"). `OscScanner` finds the sequences, `Terminal` puts them between the marks of
the shell and a reset in the order in which they were printed, and `StatusTracker` keeps the records of a pane and turns them into its state,
with the source "protocol".

Ladybird's own OSC 7711 is older and can do two things more: give the pane a name, and say how to start the program again. It needs no library
either:

```sh
printf '\033]7711;status=working;reason=indexing\007'
printf '\033]7711;status=waiting;reason=approve the migration?\007'
printf '\033]7711;status=done\007'                   # also: failed, idle
printf '\033]7711;label=indexer\007'                 # the name of the pane; an empty one takes it away
printf '\033]7711;resume=myagent --continue\007'     # how to start it again after a restart of the server
```

- It ends with BEL, as here, or with `ESC \`. Unknown keys are ignored. `reason=` and `resume=` take the rest of the
  sequence, `;` included, so they come last.
- `resume=` is a command with the quoting of a shell. It is accepted only when it names the program that runs in that pane.
  A shell cannot set one, and neither can programs that print what others wrote, such as `ssh`, `curl` or `cat`
  (docs/SECURITY.md, "Resume commands").

Heuristics (lb-term, source "heuristic") when a program does not speak the protocol:
- Agent detection from the command lines of the processes in the terminal's foreground: `claude`, `codex`,
  `gemini`/`agy`, `aider`, in a shell too (docs/attention.md, "Which panes have an agent").
- Output in the last 1.5 s → `working`; BEL or OSC 9/777 notification → `waiting`; agent prompt patterns
  (e.g. permission questions, "Do you want", "❯ 1. Yes") → `waiting`; quiet for 4 s after work → `done`
  for agents, `idle` for shells. Process exit → `done` (code 0) or `failed` (non-zero, reason "exit N").
- OSC 0/2 → title, OSC 7 → cwd.

## Persistence and restore

- Crash-only persistence (`lb-server/src/journal.rs`): every model mutation is appended to a
  write-ahead journal, `state.journal` (CRC-framed JSON batches, fsynced), and periodically compacted
  into the `state.json` snapshot (atomic rename, generation-numbered so a crash mid-compaction is
  safe). A request that changed the model is answered only after its commit is fsynced, so an
  acknowledged change survives `kill -9` or power loss; recovery replays the journal up to the first
  torn record. Scrollback is flushed every 2 s.
- On start the server restores sessions, tabs, layouts and scrollback. Each pane is respawned in its last
  cwd: shells always, and an agent that ran in one is typed into it again (`lb-server/src/typed.rs`: once the shell
  has said with OSC 133 that it takes a command line); Claude Code and Codex with their conversation; other programs
  only if they have a `resume` command (from the protocol, or a Lua `ladybird.resume_rule`). Otherwise a shell is
  started and the old command is shown, dimmed, as a hint line.
- Which conversation an agent goes on with is decided in `lb-server/src/resume.rs`, for all panes at once, so that no
  two open the same (docs/sessions.md, "Agents and their conversations"). A pane whose agent shows its list is
  `waiting` with the reason `which conversation?` (`lb_proto::model::WHICH`). An agent that ends with an error at
  once, before anybody typed, found nothing to go on with: it is started once more with a new conversation.
- `ladybirdd --no-restore` starts empty. `lb kill-server` stops the server gracefully (state kept).

## Replacing the server while programs run

The server owns every terminal, so for a long time a new version could only take over after all
programs had ended. `lb server restart` replaces it and ends none (`lb-server/src/handover/`, macOS and
Linux). The rule behind every step: until the new program has shown that it can go on, the old one can
go back to work as if nothing had happened, and from then on somebody always holds the terminals.

### How

The running process executes the new program in its own place (`execve`). The process id stays, so the
programs stay its children and their exit codes arrive, and systemd, launchd or a container that
started the server see no change. Terminals, listening sockets, the lock of the home and connections on
the Unix socket stay open as inherited descriptors. What only memory knows goes over in a document.

1. **Ask.** `server.restart { program? }`, for the owner only. `lb` names the `ladybirdd` beside it; without a
   name it is the file that the server was started from. It has to be a program of the user or of root that
   nobody else can write, and its version must not be older.
2. **Rehearse.** The new program is run as a child (`--rehearse`), with a document of the state as it is now as its
   standard input and nothing else: no lock, no socket, no file of the home. It builds every terminal
   from it and asks itself for the state and for the text of every pane. The old server works on meanwhile. A
   crash, a wrong answer or none within a minute ends it here.
3. **Save.** State, scrollback and history, as at any other time, so that a power cut now costs no more than
   usual. A full disk does not stop the change: everything goes over in memory.
4. **Come to rest.** Requests that change something finish, and new ones wait in their socket. Scripts stop between
   two events. The I/O threads stop: what programs print stays in the kernel's terminal buffer. What was read is
   parsed to the end, and the tasks of all connections stop at a known byte. This has to be true at one moment,
   within half a second. Otherwise everybody goes on, and the next attempt follows, for 20 seconds in all. A
   request that takes longer than a quarter of a second is waited for before anybody is stopped, and so is what is
   being saved. Nothing new is saved meanwhile, so a slow disk does not keep the change from finding its moment,
   and nobody stands still because of it.
5. **Guard.** The final document is written, and the server forks a guard: a copy of itself that holds the document and all
   descriptors, and does nothing but wait at a pipe.
6. **Execute.** The file is compared with the one that was rehearsed, and the process executes it.
7. **Go on.** The new program takes the descriptors, builds the terminals, answers its own first questions over a
   socket, sends the guard away, and only then reads and writes terminals and connections again. While they go on
   already, it opens the command history and reads `init.lua`, like a reload: neither a slow disk nor a slow
   script holds anybody up, commands that end meanwhile are recorded, and who asks for a script waits for it. (On a
   full disk the history can be searched again once there is room.)

A signal to stop that comes in the middle of this stays with the process, and stops whoever goes on. For that only one
thread of the server hears these signals, and it stops listening right before step 6. What the server starts would
inherit the deafness of the others, so it is started with `lb_common::child`, which gives it its hearing back.

### The document

It is in shared memory without a name (`memfd_create`, or `shm_open` and `shm_unlink` at once), so that neither
a full disk nor another user has a part in it, and no text of a terminal is written anywhere. In front are a magic
number and the number of the format, then JSON, then the snapshots of the terminals ("Snapshots" below) as they
are. Times are written on the clock that counts since the computer started, which both programs read alike.

A server reads the documents of all versions since the first that had one. New fields are additions with a default, and
one of the first documents, with some of everything in it, is kept for the tests, so that no later version forgets this
(`lb-server/tests/handover_stored.rs`). What is only convenient (what a pane is waiting for, how a client's link was)
stands in parts of its own: a part that a later version no longer understands is dropped and found out anew, it does not
stop the change. Terminals, descriptors, the model and what is typed or printed but not delivered must be understood.

### What goes over

- Panes with everything a snapshot holds, command blocks and line numbers, sizes, half-read escape sequences
  and characters, titles, working directories, undoable closes with the rest of their time.
- Typed text that the program has not read yet, and what clients have sent or were to be sent, to the byte.
- Exit codes, also of programs that end during the change.
- The agent in a pane, what the pane waits for, with the id of its question, timers of the status, `lb wait` and other
  requests that take long.
- Fleets with their running checks and time limits, plans (`lb plan` keeps its connection), shares, uploads in pieces,
  commands that the history has not saved.
- Windows on this computer, `lb attach`, MCP and everything else on the Unix socket: the same connection goes on.

### What does not

- Connections by WebSocket (browsers, `ws://`, `wss://`): the state of TLS cannot be handed to another program. They
  end, and the clients connect again by themselves. Address, certificate, token and shares stay the same. Who asked
  for the change over such a connection finds the answer in `server.info` (`last_restart`).
- Forwarded TCP connections (`tcp.forward`) end. The client is told.
- Lua state: `init.lua` is read again, as by a reload, and its timers start anew. A script that waits for an
  answer (`ui.pick`) or works for long is not cut off: the change waits for it, and gives up after 20 seconds.
- Windows (the system): a program cannot replace itself there. `lb server restart` says so.

### When something fails

| What | Then |
|---|---|
| The new program is refused, crashes or hangs in the rehearsal | The old server goes on. It never stopped. |
| Something does not finish in time | The old server goes on, and says what was in the way. |
| `execve` fails, or the file has changed since the rehearsal | The old server goes on. |
| The process is killed while the guard is there | The guard executes the old program with the document: programs live on. |
| The new program crashes before it has taken over, or says nothing for 30 seconds | The same; one that hangs is killed first. |
| The file of the old program is not there any more, as after an update | The server has kept it open since it started. A copy is in the home for as long as the change takes (`.ladybirdd-before`). |
| The process is killed before the guard is there, or once the new program has taken over | As any crash of a server ("Persistence and restore"). |

A guard that takes over is no longer the parent of the programs. macOS still tells it their exit codes; on
Linux a pane then says that the code is unknown. A check of a fleet that ran is started again.

Tests put a fault into every one of these moments (`LADYBIRDD_FAULT`, debug builds only; `lb-server/tests/handover.rs`,
`handover_state.rs`). `handover_load.rs` changes the server under a flood of output, an editor and a build, and on a disk that
is slow or full on purpose.

### Ways that were rejected

- **A new process that gets the descriptors over a socket.** The programs would not be its children: no exit codes, and on
  macOS nobody who could collect them. The process id would change, and a supervisor would end everything with the old one.
- **A small keeper process that is the parent of all programs, for ever.** It makes updates easy, but every
  program would start in another way than today, on every day and not only when there is an update.
- **The document in a file.** It fails when the disk is full, and puts text from terminals where it does not belong.
- **Stopping first and proving then.** A new program that hangs would stop every pane for as long.
- **Only connecting again, for everybody.** A request that was under way when the connection broke may have been
  carried out or not. Those who can keep their connection never have to know.

## Snapshots

`Terminal::snapshot()` is what `pane.attach` sends and what `scrollback/<pane-id>.bin` holds. It is
terminal output: any terminal can show it. A terminal of the same size that takes it with
`Terminal::feed_snapshot` (or `SnapshotReader`, in pieces) is then equal to the original in every
cell, cursor, mode, stack, image and line of history, and stays equal with the output that follows.
`Terminal::snapshot_last(n)` is the same with the newest `n` lines of history only, for a slow link; when that left
older ones out, `has=h` at its end says so. `snapshot_lines` gives some of the older lines, and `put_above` puts them
where they belong (`lb-term/src/older.rs`).

A few states cannot be reached by output that starts on an empty screen: half a wide character in
the last column, a soft wrap on the last row, a pending wrap on a row that already wraps, a cursor
saved on the other screen. A snapshot of one of these starts with one more part (`lb-term/src/exact.rs`):

    ESC ] 7711 ; snap=1 ; <length of the output> ; <base64 of an LZ4 block> ESC \

It lists the cells, cursors and images that a replay gets wrong, and is applied after that much
output if the sizes match. It is left out when a replay is exact without it. Everything that does
not know it ignores it: plain `feed`, older clients, the web client, other terminals; they show what
they showed before. A program cannot send one, since only the first byte of a snapshot is looked at.

## Memory

- alacritty keeps 24 bytes per cell, about 20 MB for 10,000 lines of 80 columns. Once a pane has been
  quiet, its oldest rows are packed and LZ4-compressed, 256 at a time (`lb-term/src/cold.rs`,
  `compact.rs`); the newest 128 to 383 stay as they are. The parser has no part in it. The server
  does it in the round that also saves scrollback (every 2 s, panes with more than 256 KiB of new
  output wait), the GUI on the pane's parse thread after 2 s without output.
- Text, search, snapshots and copy mode read compressed rows where they are. Scrolling up to them,
  folds, selections and a change of width turn them back into plain rows first. No reader sees a
  difference: `cold_tests.rs` and the fuzz target `cold` compare with a terminal that never compresses.
- Setting `scrollback_compress`, on by default, applies at once in both directions.
- macOS malloc keeps the pages of freed rows. The app sets `MallocSpaceEfficient=1` for the window in
  Info.plist, and the window drops it at once (`lb-gui/src/main.rs`). `ladybirdd` for the same reason starts itself over once, with the
  same pid, as `MallocSpaceEfficient=1` is only read at that point (`lb-server/src/limits.rs`). Panes do
  not inherit it. With glibc the server calls `malloc_trim` after compressing or closing panes. In a
  Debian 13 container (aarch64), 20 full panes take 37.9 (35.6-40.1) MiB of PSS with the call and
  368.0 (353.7-380.9) without it; after closing them 9.4 (8.3-10.2) and
  311.6 (263.9-318.9). RSS falls with it there.

`bench/footprint.py`, physical footprint of `ladybirdd` in MiB, median (lowest-highest), Apple M4, full =
11,000 lines printed into 10,000 of scrollback:

| Panes | 0.6.0, 80x24 | now, 80x24 | 0.6.0, 160x48 | now, 160x48 |
|---|---|---|---|---|
| none | 5.3 (4.8-5.5) | 3.5 (3.5-3.6) | | |
| 1 empty | 5.7 (5.6-5.9) | 3.7 (3.7-3.8) | 8.1 (8.0-8.1) | 4.0 (4.0-4.0) |
| 20 empty | 8.2 (8.0-8.5) | 5.9 (5.8-5.9) | 16.0 (16.0-16.2) | 11.6 (11.5-11.6) |
| 100 empty | 17.7 (17.6-17.9) | 14.2 (14.1-14.3) | | |
| 1 full | 26.5 (26.4-26.9) | 5.2 (5.0-5.2) | 60.4 (48.7-61.5) | 6.5 (6.4-6.6) |
| 20 full | 410.1 (409.1-411.0) | 36.2 (34.8-37.8) | 826.6 (821.1-832.1) | 68.5 (65.0-70.8) |
| 100 full | 2018.3 (2015.3-2019.6) | 167.8 (163.2-170.9) | | |

Resident memory (RSS) hardly changes, because macOS leaves freed pages in it until another program
needs them. `scrollmem` (an example of lb-term) measures the time: feeding costs the same with
compression on and off, and the first 8 MB after a quiet spell cost 7 ms more (14 ms at 160x48).

## Lua config (`init.lua`)

```lua
local lb = ladybird
lb.set { theme = "Ladybird Night", font = { family = "JetBrains Mono", size = 13 } }
lb.bind("cmd+d", "split.right")
lb.bind("cmd+shift+d", "split.below")
lb.bind("ctrl+a r", "mode.enter", { name = "resize" })   -- key sequence
lb.mode("resize", { { "left", "pane.resize.left" }, { "right", "pane.resize.right" }, { "escape", "mode.exit" } })
lb.action("deploy", "Run deploy in a split", function(ctx)
  local env = lb.ui.pick { title = "Environment", items = { "staging", "production" } }
  if env then lb.run { command = "make deploy ENV=" .. env, split = "below", label = "deploy" } end
end)
lb.on("pane.status", function(ev) if ev.status.state == "failed" then lb.notify { title = "Failed", body = ev.pane } end end)
lb.resume_rule("claude", { "claude", "--continue" })
```
Lua API: `set bind unbind mode action on run send capture notify ui.pick ui.input resume_rule state`.

## GUI (`crates/lb-gui`, binary `ladybird`)

Pure Rust, no web view, no immediate-mode toolkit. Goals: at least as fast as the fastest terminals in
throughput, input latency, startup, idle CPU and memory; and a clean, quiet look.

- Window/event loop: `winit`. Rendering: `wgpu` (Metal on macOS) with our own pipelines:
  - cell backgrounds + glyphs as **instanced quads** from a glyph atlas (one draw call per pane);
  - glyphs rasterized once (cosmic-text / swash, system font fallback incl. Hangul/CJK and emoji);
  - per-row damage tracking; redraw only on change (`ControlFlow::Wait`), never a busy loop;
  - output is coalesced: PTY bytes are parsed as they arrive but a frame is produced at most once per
    display refresh;
  - chrome primitives (rounded rects, 1px borders, soft shadow, text runs, a small icon set) in the same pass.
- Emulation in the client uses the same `lb_term` (alacritty_terminal based) as the server. Only **visible**
  panes are attached (and hold a client-side terminal); hidden tabs detach and reattach from a snapshot.
  - (v0.3, latency) Each attached pane parses on its own thread (`term/pane_term.rs`); the UI thread only
    forwards output, locks a pane briefly to build its damaged rows, and draws a key's echo in an early
    frame (`app/parse.rs`), so a flooding pane cannot delay typing in another. `LB_PARSE_THREAD=0` parses
    on the UI thread instead.
- Keys: `term/keys.rs` makes one `Press` of a key event. Chords and one-letter commands have the Latin
  letter that is printed on the key (`input/layout.rs`), text keeps the character of the layout.
  - `app/typing.rs` finds out after every event what the keyboard is for: text for a pane, text for a field,
    or commands (the next key of a sequence, copy mode, labels, key modes). For commands the input method is
    switched off. A syllable that is being composed is finished first, at the place where it is shown.
  - Under X11 winit cannot switch it off for a moment: it would get no key after that. It stays on there, and
    `app/hand.rs` tells the letters from what it shows, and takes the commands out of what it composes.
  - winit 0.30 drops the key that ends a Hangul syllable on macOS. `app/macos.rs` looks at such a key before
    the input method has it and finishes the syllable; the rules are in `app/ime.rs`.
  - `app/typing_tests.rs` types into the real app and a real shell, through a model of X11, winit and ibus
    (`app/drive_x11.rs`), and on a Mac through one of AppKit, winit and the two-set input method
    (`app/drive_mac.rs`).
- The core (`app.rs main.rs model.rs render/ term/ layout/ net/ input/`) implements the primitives in
  `ui.rs`; the chrome (`chrome/ theme/`) builds on `ui.rs` and `model.rs` only.
- `ui.rs`: immediate drawing + hit testing for the chrome:
  ```rust
  pub struct Rect { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }
  pub struct Rgba(pub [f32; 4]);
  pub enum Weight { Regular, Medium, Bold }
  pub enum Icon { Plus, Close, Split, Search, Bell, Gear, Dot, Chevron, Server, Terminal, Agent, Check, Warn }
  pub struct Input { pub mouse: (f32,f32), pub clicked: bool, pub double: bool, pub scroll: f32,
                     pub keys: Vec<Key>, pub text: String, pub mods: Mods }
  pub trait Painter {
      fn rect(&mut self, r: Rect, radius: f32, fill: Rgba);
      fn border(&mut self, r: Rect, radius: f32, width: f32, color: Rgba);
      fn shadow(&mut self, r: Rect, radius: f32, blur: f32, color: Rgba);
      fn text(&mut self, x: f32, y: f32, text: &str, size: f32, weight: Weight, color: Rgba) -> f32; // returns width
      fn measure(&mut self, text: &str, size: f32, weight: Weight) -> (f32, f32);
      fn icon(&mut self, r: Rect, icon: Icon, color: Rgba);
      fn push_clip(&mut self, r: Rect); fn pop_clip(&mut self);
  }
  ```
  Chrome entry points, which the core calls each frame that needs a redraw:
  `chrome::layout(window: Rect, state: &AppState) -> ChromeLayout { sidebar: Option<Rect>, tabbar: Rect, workspace: Rect, statusbar: Option<Rect> }`
  `chrome::draw(p: &mut dyn Painter, input: &Input, state: &AppState, l: &ChromeLayout) -> Vec<Intent>`
  `chrome::wants_keyboard(state: &AppState) -> bool` (an overlay has focus; keys go to chrome, not the pane).
- Look: one accent colour (ladybird red), neutral greys, 1px hairlines, no gradients, no clutter.
  Visible by default: a slim tab bar (status dots on tabs) and the panes. Sidebar (sessions across
  servers, grouped *needs you / working / done*), session picker, command palette, activity list and
  settings are toggled overlays. Everything else lives in the palette.
- Desktop integration: native notifications when a pane in a background tab starts waiting or fails;
  dock badge with the count of panes that need you (docs/attention.md); drag-and-drop files (uploads via `fs.upload` to remote
  servers, local servers just paste the quoted path); clipboard sync between servers.
- Shared state: `model.rs` (`AppState`, `Intent`) — see the file.

## CLI (`lb`)

Finds the server via `$LADYBIRD_HOME/server.json` / socket. Starts `ladybirdd` in the background if absent
(`lb` commands other than `version`/`help`). Commands:
`lb ls` (sessions/tabs/panes with status), `lb run [--label L] [--split right|below|tab] [--cwd D] -- cmd...`,
`lb wait L`, `lb capture [-b] L`, `lb send L 'text\n'`, `lb events [--kind k]` (JSON lines),
`lb status L working [--reason r]`, `lb notify "title" "body"`, `lb open` (launch GUI / print browser URL with token),
`lb do script.lua`, `lb api [method]`, `lb call method '{json}'`, `lb server [start|stop|status]`,
`lb attach L` (raw TTY attach in the current terminal, detach with ctrl+\), `lb version`.
Output human-readable by default, `--json` everywhere. The full, generated reference of every command is docs/cli.md.

## Quality bar

- Rust: `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, tests per crate. No `unwrap()` on I/O paths.
- E2E (`tests/e2e/`): start a server in a temp `LADYBIRD_HOME`, drive it with `lb` and the WebSocket,
  restart it and check restore; launch the GUI and drive it (screenshots via `screencapture`).
- Performance targets (benchmarked against Ghostty and others in `bench/`): throughput (`cat` of a 100 MB file,
  `yes | head -c 500M`) at or above Ghostty; keystroke-to-photon latency below Ghostty; cold start < 150 ms;
  idle CPU 0 %; RSS < 60 MB with 10 panes; 50 panes without slowdown. Measure, do not assume.
- No telemetry, no network calls except to configured servers.

## Terminal and workspace details

No webview, no plugin host: customization is Lua `init.lua` and the `lb` CLI and shell hooks.

**Terminal**
- OSC 7 cwd: new splits and tabs inherit it.
- OSC 8 hyperlinks: kept per cell (alacritty hyperlink ids); cmd+click opens. Hover shows the target URL in a small tooltip.
- OSC 52 clipboard write only (read requests ignored, never answered). The window writes it to the system clipboard; it works through SSH/tmux.
- OSC 133 shell integration (A/B/C/D markers, plus `D;<exit>`), tracked as **command blocks**:
  `Block { id: u64, prompt_line: i64, cmd_line: i64, output_start: i64, output_end: Option<i64>, exit_code: Option<i32>, command: Option<String> }`
  (absolute line numbers in scrollback-space). lb-term exposes `blocks()`. When markers exist, exit status comes from them, not heuristics.
  - The server ships zsh/bash/fish integration snippets. It injects them automatically for shells it spawns via ZDOTDIR / `--rcfile` / XDG wrappers, with no user file edits and opt-out with setting `shell_integration = false`.
  - Methods: `pane.blocks { target, last?: n }` → `{ blocks }`; `pane.capture` takes `block: "last" | <id>` (that block's output only) or `lines`.
  - GUI actions: `block.prev`, `block.next` (scroll to prompts), `block.copy_output` (last or the block under the cursor). Failed blocks get a thin red mark in the gutter (no other decoration).
- File links: detect `path:line[:col]` (also `path(line,col)`, `--> path:line:col`, `at path:line`) in visible text, relative to the pane cwd, existing files only (checked off the render thread, cached).
  - Cmd+click, or hint mode (action `hints.open`: label every link/path on screen with 1–2 letters, type to open), opens it.
  - The handler is setting `open_handler`, a template with `{file} {line} {col}`. Default: `$VISUAL`/`$EDITOR` if it is a GUI-capable command such as `code -g {file}:{line}:{col}`, `zed {file}:{line}:{col}` or `subl`, else `open {file}`. The GUI opens local files only; a file link in a remote pane copies the path.
- Search: `search.open` → regex (Rust `regex` via alacritty RegexSearch) over the whole scrollback, run incrementally/off the frame path. It shows the match count (`3/41`) and prev/next (enter / shift+enter), plus a case toggle. There must be no jank on 100k-line scrollbacks.
- Keyboard: the full kitty keyboard protocol (CSI > flags u push, CSI < u pop, CSI ? u query, CSI = flags u set; disambiguate, report events, alternates, all keys as escapes, associated text) plus xterm modifyOtherKeys fallback. Cmd/Ctrl/Shift+Enter, Ctrl+Tab and similar must reach TUIs distinctly when the app has asked for them.
- Synchronized output (DEC mode 2026): the GUI does not present a pane's frame while it is inside a sync update (150 ms safety timeout). The snapshot preserves the mode.

**Workspace**
- Git info (the server computes it, read-only, off-thread, throttled to at most 1 per 2 s per repo, triggered by cwd change or a quiet period after a command finishes): `Pane.git: Option<GitInfo { repo: String, branch: Option<String>, dirty: bool, ahead: u32, behind: u32 }>` (additive `#[serde(default)]`).
  - Use a fast read: parse `.git/HEAD`, plus `git status --porcelain=v2 --branch -uno` with a timeout, run with low priority. No libgit2 unless measured faster.
  - The window shows `repo · branch` plus a dot when dirty, in the sidebar and as a tab tooltip; the tab title stays clean.
- CLI:
  - `lb open [file[:line[:col]]]`: no argument opens the GUI; with a file it uses `open_handler` (the GUI's code and policy: `lb_common::open`); with an http(s)/mailto/file URL it opens what a click would.
  - `lb capture L --last-block | --block ID | -n N`; `lb blocks L`; `lb send`; `lb wait`; `lb notify`.
  - `lb diff L`: capture the last block and, if it looks like a unified diff, print it clean (for agent hand-off).
- `notify` falls back to a native macOS notification from the server when no GUI is attached (`osascript -e 'display notification ...'` with no sound, rate-limited).
- Context copy: action `context.copy` (palette + keybind cmd+shift+c by default) opens a 3-item picker: *last command output*, *pane cwd*, *selection with file:line context* (`path:line-line` header + the lines when the selection maps to a file shown in the pane, otherwise the plain selection).
  - The target is the clipboard, or `context.send` to another pane (pick a pane; pasted with bracketed paste).

**Reliability tests (must pass before release)**
- `kill -9 ladybirdd` with active agents (fake agent scripts) → restart restores layout, scrollback and resume; the GUI reconnects by itself.
- Hangul IME: composition in a shell prompt and in a full-screen TUI (vim and a readline prompt) with no dropped or duplicated jamo. Preedit is drawn at the cursor and committed once.
- Huge paste (50 MB, including binary/NUL bytes): chunked writes, no UI stall over 1 frame, no OOM; a confirm prompt above 5 MB (setting).
- Huge output: `cat /dev/urandom | head -c 200M` and `yes` for 60 s. Server and GUI memory stay bounded (scrollback cap) and the UI stays responsive.
