# Protocol history, 0.1 to 0.7

Which version of the server knows what, for people who write a client or a script that has to work with
older servers. The reference is [ARCHITECTURE.md](ARCHITECTURE.md) and, for the server you have, `lb api`.
Changes since 0.8 are in [CONTRACT-CHANGES.md](CONTRACT-CHANGES.md); what users notice is in the
[changelog](../CHANGELOG.md).

Everything here is additive unless it says otherwise. New fields are optional and are left out when they
are empty, so an older client reads what a newer server sends. An unknown method answers
`not_found` with "unknown method …".

## 0.1

The model, the methods and the frames described in ARCHITECTURE.md, and:

- Binary kind 3, a snapshot that replaces what the client has of a pane. It is sent when output for a slow
  client overflowed. JSON clients get the event `pane.resync { pane, snapshot_b64 }` for it. At most one per
  pane and connection every 500 ms.
- `pane.focus { target, direction? }`, `pane.clear { target }`, `server.stop {}`.
- `pane.blocks { target, last? }` and `pane.capture { block: "last" | id }`, for shells with OSC 133 marks.
- `wait` also ends when a shell with those marks finishes a command, not only when the process exits.
- `fs.upload` in pieces: `{ name, data_b64, more: true }` answers `{ path, upload_id }`, the rest goes with
  `{ upload_id, data_b64, more }`. A frame is at most 16 MiB, a file 512 MiB.
- A `command` given as a string without shell syntax (`"bash"`, `"htop -d 5"`) is started directly. One with
  shell syntax runs in `$SHELL -lc`.
- `lua.exec { code }` and `config.error { message }`, which `api.list` leaves out on purpose.
- `scrollback/<pane>.bin` holds a snapshot, not raw output.

## 0.2

- Binary kind 4: TCP data for `tcp.forward { channel, port, host? }` and `tcp.close { channel }`, loopback
  targets only. An empty payload closes the channel.
- `server.json` has `tls` and `fingerprint`. The TCP port speaks TLS when it listens beyond loopback, or
  with `--tls`, and then refuses `/ws` without TLS from the network.
- Session tree: `Pane.lineage`, `session.tree`, `session.export`, `session.import`. `pane.fork` takes `label`
  and `block`; `run` takes `target`, `resume`, `agent` and `lineage`.
- `config.set { key, value }` writes `settings.lua`, never `init.lua`. `config.changed` carries
  `{ ok, error? }`. Config files are read again when they are saved.
- `clipboard.set` takes an opaque `source`, which the `clipboard` event returns. Over 1 MiB is refused.
- `ui.pick` and `ui.input` in Lua honour `timeout_s` (60 s if absent, 600 s at most). A connection that has
  not subscribed to events gets null at once.
- **Stricter than 0.1:** a listener on loopback answers 403 to a foreign `Host`; `/ws` refuses every `Origin`;
  the Unix socket checks the user of the other end; `OSC 7711 ; resume=` counts only for the program that runs
  in the pane; the ratio of `pane.split` is kept between 0.05 and 0.95.
- New in the home: `servers.json`, `known_servers.json`, `tls/`, `trusted.json`.

## 0.3

- A request that changed the model is answered once the change is on the disk (`state.journal`).
- `pane.resize` takes `cell_w` and `cell_h`, the size of a cell in pixels.
- Sharing: `share.create`, `share.list`, `share.revoke`. `/ws` accepts share tokens, and requests made with
  one pass an allowlist. `presence.set`, `presence.list` and the event `presence`.
- `pane.tap { target, on? }` with the event `pane.input_tap`, and `pane.feed { target, data | data_b64, flush? }`.
- History: `history.search`, `.get`, `.delete`, `.prune`, `.stats`, `.private`; `search.scrollback`;
  `pane.reveal { target, line }` with an event of the same name.
- `Lineage.worktree`: the git worktree a pane was started in.
- `servers.json` has `clipboard_sync` (`off`, `receive` or `both`; `receive` if absent).
- New in the home: `state.journal`, `history.db`, `shares.json`, `plans/`, `worktrees/`, `logs/`, `crashes/`.

## 0.4

- Flow control: `conn.flow { window? }`, and binary kind 5 with the bytes a client has consumed.
- `pane.attach` also answers `blocks`, `blocks_first_line` and `blocks_bottom_line`. Blocks have `started_ms`
  and `ended_ms`.
- The browser client at `/app`. `/ws` accepts the token as a subprotocol (`ladybird, lb.token.<token>`) and
  the `Origin` of the server itself.
- Shares of a pane or session that is gone are removed when the server starts, since ids can begin again.
- The terminal answers XTVERSION, DECRQSS, more DEC status reports and `CSI 16 t`, and reports the mouse in
  pixels (mode 1016).

## 0.5

- `ai.context { target?, block?, lines?, question? }`: one redacted command block, for a model on the
  client's side. The server talks to no model.
- `pane.attach` answers `cell_px`, the cell size in which the pane's images are measured.
- `servers.json`: SSH entries with `native` use the SSH client that is built in.
- `lb review --json` and `FILE.runbook.json` (docs/plans.md, docs/runbooks.md).

## 0.6

- `Pane.attention`, `attention.list`, `attention.ack` and the event `pane.attention` (docs/attention.md).
- `wait` takes `until` (`done`, `exit`, `idle`, `prompt`) and `fresh`, and also answers `attention`.
- `layout.list`, `layout.get`, `layout.save`, `layout.load`, `layout.delete` (docs/sessions.md).
- `state.json` has `schema: 2` and, for each pane, what a restart needs.
- `servers.json`: `jump`, `local_forwards`, `remote_forwards`, `forward_agent`.
- **Changed:** `notifications` is off unless it is set.

## 0.7

- Undo: `pane.close`, `tab.close` and `session.kill` take `undo_s` and then answer `{ undo, undo_s }`;
  `close.undo { undo? }` brings the panes back, their programs still running. `layout.rename { name, to }`.
- Fleets, for the owner only: `fleet.run`, `.list`, `.get`, `.compare`, `.pick`, `.stop`, `.clean` and the event
  `fleet.changed` (docs/fleet.md).
- `run` takes `focus: false`. It refuses a folder in a worktree that is gone. `tab.create` and
  `session.create` take `env`.
- `server.info` has `save_error` while the disk refuses writes, `server.json` has `listen`.
- Clients that subscribe to events also get `notify` events about the server itself. A connection whose
  events queue up to more than 16 MiB is closed; queued `state.changed` events replace each other.
- A snapshot can start with a part that is not output (ARCHITECTURE.md, "Snapshots"). A client that does not
  know it ignores it.
- `wait { fresh: true }` counts from the last `pane.input` to the pane, if that was within 60 s.
- `config.set` refuses values that would not load, and `config.get` has `overrides`, the keys that
  `settings.lua` sets.
- **Stricter:** a label that reads like a pane id (`p12`) is refused.
- Files that cannot be read are kept as `NAME.bad`, and a state of a newer format as `state.json.vN`. Nothing is
  overwritten.
