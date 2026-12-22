# agents (v0.2): MCP server, session tree, agent supervisor, approval routing

- Read CAMPAIGN-2 / AGENT-BRIEF / ARCHITECTURE. Checked MCP spec: latest is 2026-07-28 (stateless, per-request `_meta`, `server/discover`, `resultType`); legacy `initialize` era is 2025-11-25 and earlier. rmcp 3.16 supports both, but pulls tokio + schemars into the sync `lb`; decided on a small dual-era stdio server in lb-cli/src/mcp.rs (no new deps).
- Done: lb-proto `Pane.lineage` (additive), lb-server `tree.rs` (session.tree, session.export, session.import, snapshot sanitizer, fork command rule), api.rs: pane.fork label/block/lineage, run target/resume/agent/lineage. Stubs + clap surface for lb-cli mcp.rs/tree.rs/agent.rs, test harness lb-cli/tests/common.
- Workers (agy): w1 agent.rs, w2 tree.rs (CLI), w3 lb-cli/tests/agents.rs, w4 lb-server/tests/session_tree.rs. Me: mcp.rs + tests/mcp.rs + docs/mcp.md + skill.
- Blocker (not mine): workspace build broken at the moment by lb-term `mod graphics` (file missing) and lb-config recipes include_str! of examples/recipes/*.lua (missing). Retrying.
- All four workers finished; reviewed every file. Fixes on review: tree children in creation order (w4 found it), extract_prompt picked "2. Yes, and allow ..." as the question (now the question line above plus up to 3 context lines), MCP run+wait overwrote `pane`, tree render shows label and branch, agent wait validates states.
- Tests green: lb_cli bins 42, tests/mcp 8, tests/agents 10; lb_server tree unit 7, tests/session_tree 9. clippy -p lb_cli -p lb_server --no-deps clean. docs/mcp.md and skills/ladybird/SKILL.md written.
- Lead request: ui.pick/ui.input timeout_s (default 60, cap 600) and immediate null for unsubscribed conns (server.rs ui_request_blocking + tests/ui_prompts.rs).
