# review (v0.5.0): `lb review`, GUI review overlay

- Started 2026-12-23: read CAMPAIGN-5/3, plans.md, orchestrate-v3, SKILL.md, worktree.rs, lb-server git.rs, chrome/mod.rs, testing.rs.
- Plan: lb-cli `review.rs` (CLI, JSON, pager pane; helper subagent "review-cli"), lb-gui `review/` (diff parser, lexer, view, actions, loader, a11y) by me.
- [review-cli] 04:41 review.rs + Cmd::Review written; worktree::resolve now pub(crate). Building.
- [review-cli] 04:44 docs: plans.md ## Review, SKILL.md line, CONTRACT-CHANGES line. lb_term build broken by another agent (graphics/mod.rs E0509), waiting to run integration tests.
- GUI: review/{mod,diff,lex,view,a11y}.rs written; wired: main.rs mod, model.rs Overlays.review/Overlay::Review, chrome/mod.rs Modal::Review, app.rs UserEvent::Review, actions.rs review.open/review.ax, a11y tree/glue/mod (Snapshot.review, Target::Review), i18n Rv* keys, palette BUILTINS + lb-config BUILTIN_ACTIONS/PALETTE_ONLY review.open. Next: build, tests, sidebar button.
- [review-cli] 04:49 done: tests/review.rs 7/7, review unit tests 6/6, worktrees 8/8, clippy clean for review files (lb_cli bin clippy currently fails only in runbook.rs, plan::tests::rejects_bad_plans fails from runbook work; not ours). docs/cli.md not regenerated (needs a release build).
- [review] GUI done: 51 review tests green (parser incl. real git worktree diff, lexer, Recorder renders en/ko, keys, confirmation routing, a11y nodes + whole tree, sidebar chip/palette). Offscreen PNGs inspected (unified, split, Korean confirm). Sidebar overview test adjusted for the chip. Size: lexer ~15 KB, parser ~20 KB object at -O3 (standalone rustc), no new crates; syntect not in the registry and not fetched.
- Not mine, failing at the time: lb_gui non-test build (runbook.rs uses lb_config, a dev-dep only), bidi_tests x4, runbook polls test; lb_term clippy (chunks_exact in graphics2 files).
