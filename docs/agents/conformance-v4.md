# conformance (v0.4.0) log

- Gate open (v0.3.0 tag on origin, clean tree, no bundle). CAMPAIGN-4.md copied to docs/ if missing.
- esctest (terminal-wg, moved from gnachman/esctest) is GPL-2.0: cloned into .scratch/conformance/esctest for reference only, not vendored. Cases are independent Rust tests.
- New crate tests/conformance (lb_conformance): Vt harness (replies round-trip like a PTY), real-PTY loop, case registry with Pass/Policy/Unsupported/KnownFail, harness=false runner + scoreboard writer. Workspace member added (root Cargo.toml, logged in CONTRACT-CHANGES).
- First run, cursor.rs (88 cases): real bugs found: CUU/CUD/CNL/CPL ignore margins; CUU/CUD/CHA/HPA in DECOM re-apply the margin offset (cursor jumps down); CPR not relative in DECOM; DECRC doesn't restore DECOM; LF ignores LNM (vte calls linefeed, never newline).

## Round 2 (cases + fixes)

- Wrote sgr, input, kitty, sync, width, vttest, pty and rqss (XTVERSION/DECRQSS). Subagents
  wrote erase, tabs and margins (228 cases), plus colors, winops, charsets, reports, decrqm,
  modes and reset.
- Fixed 32 known failures in xterm.rs (handler level, no fork-semantics impact) and fork
  `CSI 16 t` / `22;1 t` / `23;1 t`, with a fork_semantics carve-out for those.
- Found an alacritty 0.26 panic: `push_keyboard_mode` at depth 4096 calls
  `title_stack.remove(0)`. Wrapped in `xterm::kbd_push`; covered by
  `kitty_stack_depth_is_bounded`.
- Wide-char repair: split the glyph at the edit boundaries before the edit, plus an after-pass.
  An after-pass alone mis-paired halves (fuzz_snapshot_round_trip case 147). A
  fuzz_snapshot_round_trip scan of all 500 cases shows no orphan wide chars.
- Corrected a subagent test: `ed_1_on_second_row_clears_first_row` expected 3 cleared columns
  where the cursor was at column 2.
- Final: 828 cases, 704 pass, 28 policy, 81 not supported, 15 known failures, 0 unexpected.
  fmt and clippy -D warnings are clean. `cargo test --workspace` is green except
  lb_gui `latbench::echo_frame_stays_fast_under_flood`, a timing test that failed at load ~14
  and passes alone.
