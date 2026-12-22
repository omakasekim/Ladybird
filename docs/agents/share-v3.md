# share (v0.3.0): scoped tokens, presence, record/replay

## Log
- Read CAMPAIGN-3, ARCHITECTURE, SECURITY. Design: allow-list per scoped connection in a new
  lb-server/src/share.rs; small hooks in conn.rs, server.rs, net.rs, api.rs, lib.rs.
- Spawned one Claude subagent for the GUI presence badges (chrome/presence.rs + model/events);
  contract in CONTRACT-CHANGES.
- Server: share.rs (tokens hashed with ring SHA-256 in shares.json 0600, Grant on ConnQueue,
  handle_scoped allow-list, scoped_event filter, presence broadcaster 20/s, reaper 1 s,
  pane.tap input copies, pane.feed through tree::sanitize_snapshot with split-sequence carry).
- CLI: share.rs (`lb share create|ls|revoke`), record.rs (`lb record`, `lb replay`, `--check`).
- Tests: lb-server/tests/share.rs (6), lb-server share unit tests (3), lb-cli tests/record.rs
  (5), lb-cli unit tests (5). All green.
- Docs: SECURITY.md "Sharing" section, docs/sharing.md, CONTRACT-CHANGES lines.
- GUI (subagent): new crates/lb-gui/src/chrome/presence.rs (initials badges top-right of panes,
  max 3 + "+N", controller/owner accent border), model.rs `AppState.presence`, events.rs
  `presence.set {name}` on connect + `presence` event, app.rs focus reporting and over-layer
  draw. 6 Recorder tests green. Not visually verified.
- Full run: share/record tests green; unrelated failures from other agents' in-progress work
  (shellint bash tests, doctor test, mcp read_only_mode tool list, config_reload, journal.rs and
  lb-gui clippy).
