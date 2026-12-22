# orchestrate (v0.3.0): worktrees, plans, MCP, agents overview

- Started: read CAMPAIGN-3, AGENT-BRIEF, mcp.md, agents-v2, SKILL.md.
- [gui-sub] agents overview row + agent_counts/next_waiting + 4 tests added in chrome/sidebar.rs; running clippy/tests
- Done: lb-proto Lineage.worktree + WorktreeRef; lb-server lineage_param accepts worktree (parent optional), tree node shows it; lb-cli worktree.rs, plan.rs, agent spawn --worktree / finish / worktrees, MCP tools spawn_agent/finish_agent/plan_run/plan_status/plan_cancel. clippy clean, unit tests green. Next: integration tests (tests/plans.rs, tests/worktrees.rs).
- [gui-sub] done: sidebar tests 8/8, full lb_gui test 274 passed earlier; clippy blocked by other agents' mid-edit errors (model.rs presence, app.rs/render/text.rs, a11y), none in sidebar.rs
- Integration tests: tests/worktrees.rs (6) and tests/plans.rs (6), helpers in tests/orch/mod.rs (isolated GIT_CONFIG_GLOBAL, fake agents, fake gh, bare remotes). Fixed on review: finish ran --commit before checking merge preconditions (now all checks first); serde flatten clash of task worktree name vs created worktree (state key `worktree_name`). MCP spawn_agent takes `bin` so tests never start a real agent.
- Green: cargo test -p lb_cli -p lb_server (27 suites, 0 failures); lb_gui chrome::sidebar 8/8. clippy --no-deps clean for lb_cli/lb_proto/lb_server/sidebar.rs except other agents' files (doctor.rs, latbench.rs, pane_term.rs). Docs: docs/plans.md (new), docs/mcp.md, skills/ladybird/SKILL.md. docs/cli.md (generated) not regenerated.
