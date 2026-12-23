# attention (v0.6.0)

Agent awareness: waiting/prompt/stalled/bell/finished/unread states, badges, agents overview,
`lb wait --until`, `lb notify`, MCP tools. Design: docs/attention.md.

## Log
- Read AGENT-BRIEF, CAMPAIGN-5/6, ARCHITECTURE. Plan: `Pane.attention` (lb-proto, additive), new
  lb-server/src/attention.rs fed from the parse turn and the ticker, `attention.list` / `attention.ack`,
  `wait { until }`, settings `attention` + `notifications` (default off), GUI badges + overview.
- Server side done: attention.rs + tests/attention.rs green; feed cost measured (feed_cost, ignored test). Next: CLI/MCP, GUI.
- CLI (lb wait --until/--fresh/--pane, lb attention) + MCP (attention, ack_attention, wait until/fresh) + GUI (badges, tab mark, agents overview, a11y, i18n, notifications gate) done; tests green. Next: config.md, docs, full checks.
- Docs: docs/attention.md (new), docs/mcp.md (tools), docs/cli.md (regenerated with debug lb), docs/config.md (regenerated), CHANGELOG 0.6.0 "Agent awareness", CONTRACT-CHANGES entries.
- Measured feed-path cost (release, `attention::tests::feed_cost`, ignored): attention calls 0.03 % of the parse turn at 64 KiB chunks, 0.17 % at 4 KiB, ~2 % at 256 B (mostly the timer pair); `Attn::on_output` 0.3 ns. Whole-run A/B was ±15 % noise on the shared machine, hence the in-loop timing.

## Files (owned this round)
- crates/lb-server/src/attention.rs, crates/lb-server/tests/attention.rs
- crates/lb-cli/src/attention.rs
- crates/lb-gui/src/chrome/agents.rs, crates/lb-gui/src/app/attention.rs
- docs/attention.md
- Small logged edits elsewhere: see docs/CONTRACT-CHANGES.md `[attention]`.

## Unverified / gaps
- GUI checked by unit tests (Recorder, AccessKit tree) only; no live window run (no-screen rule).
- `input`/`stalled` need OSC 133; direct `lb run -- prog` waiting on stdin is only seen via screen patterns.
- Final: fmt clean, workspace clippy -D warnings clean, cargo test --workspace green (2308 passed, 67 suites).
