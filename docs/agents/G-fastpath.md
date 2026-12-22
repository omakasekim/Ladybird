# G fastpath log (owner of crates/lb-term since B finished)

- 21:20 Read brief, B's log, benches. Baseline (load 3.6-4.8, 200x50, 10k scrollback, 64 KiB chunks): mixed-crlf corpus (gen_mixed.py seed 1337, `\n` -> `\r\n` as a PTY delivers it) lb_term feed 180 MB/s (172 MiB/s); urandom 55 MB/s. vte with a no-op handler only reaches 441 MiB/s on the corpus and 84 MiB/s on urandom, so batching inside the Handler alone cannot reach 2x.
- 21:35 Plan: fork vte 0.15 Parser + Processor into `src/vt/` (Apache-2.0 OR MIT, notice kept), so ground-state text reaches our handler as whole spans; escape handling stays vte's code. Fast writer in `src/fast.rs` writes cells into alacritty's grid directly; per-char `Term::input` for anything unusual. Profile: Row::reset of the recycled scrollback row is ~25% (cold memory: the row was last touched 10k lines ago).
- 21:50 Fork + fast path + scrollback warm-up working. mixed 187 -> 322 MiB/s (sb 10k), ASCII lines 230 -> 508 MiB/s. 125 old tests pass. Differential test (6000 random cases + 40 long streams, fixed seeds) passes; mutation check: 7 of 9 injected bugs caught, the 2 missed are unobservable (redundant guards). Next: more speed (CSI params, line writer), then measurements.
- 22:00 Done. Final numbers (M4, 1-min load 2.5-3.3; `examples/prof FILE 10000 200 50 5` = Terminal::feed, 200x50, 10k scrollback, 64 KiB chunks, best of 5; baseline = B's crate rebuilt unchanged in .scratch/G/baseline):

  | input | before MiB/s | after MiB/s | x |
  |---|---:|---:|---:|
  | mixed 100 MiB, CRLF (what `cat` in a PTY delivers) | 169-174 | 373-381 | 2.2 |
  | mixed 100 MiB, raw file (LF only, so lines wrap) | 157 | 297 | 1.9 |
  | ASCII lines, 105 cols + CRLF | 161 | 525 | 3.3 |
  | A's text100.txt (LF only) | 159 | 262-271 | 1.7 |
  | urandom 32 MB | 53 | 63-64 | 1.2 |

  `cargo bench -p lb_term --bench feed`, feed MiB/s before -> after: ascii 186 -> 444 (2.4x), sgr 189 -> 326 (1.7x), unicode 133 -> 207 (1.55x), tui 243 -> 444 (1.8x), osc 139 -> 165 (1.2x).
  LF-only streams stay below 2x: every row is written to the full width, and alacritty's `Row::reset` of each recycled 200-cell row is then 37% of the time (inherent to its grid).
- What changed:
  - `src/vt/`: vte 0.15 Parser + Processor forked (MIT notice in vt/LICENSE-MIT). Ground text goes to `RunHandler::input_text` as whole spans; a complete `ESC [ digits/; final` (max 16 params, no private marker, intermediate, colon or control) is dispatched in one go; after invalid UTF-8 the ESC search is not repeated (this is the urandom gain). The fork's unsafe (MaybeUninit, from_utf8_unchecked) was replaced with safe code. No unsafe added anywhere.
  - `src/fast.rs`: writes printable ASCII and 1/2-wide chars straight into the grid (same cells, occ, cursor, wrap flag as Term::input). Per-char Term::input for: insert mode, any non-ASCII charset (DEC graphics), pending wrap, zero-width/combining, DEL, C1, wide char at the last column, overwriting part of a wide char. Invalid UTF-8 goes to vte's error path.
  - Scrolling: Grid::scroll_up already rotates a ring; the cost is clearing the recycled row, which is cold. `warm_next_recycled_row` loads it one scroll early (up to 2x the last line length plus the last cell): 230 -> 364 MiB/s on ASCII lines alone. PRFM hints measured slower than plain loads, so no unsafe asm.
- Tests: 131 pass (125 old incl. snapshot fuzz, plus `fast_tests`: 6000 random differential cases + 40 long streams vs unmodified alacritty+vte with random chunk splits, comparing every cell, cursor, saved cursor, modes, history, damage, bells, sync state; exhaustive width check of the inlined CJK ranges; UTF-8 decoder vs std). Mutation check: 7 of 9 injected bugs caught, the 2 missed are redundant guards.
- Lead's bug fixes: `clear_history` now sends ESC[H ESC[2J ESC[3J (screen first, then history), so one call leaves no history (A's double call is no longer needed). ED 3 on the primary screen counts the dropped lines as evicted, so absolute lines stay monotonic, and drops finished blocks whose lines are gone (C's stale red gutter). Tests: `clear_history_single_call_leaves_no_history`, `ed3_drops_blocks_whose_lines_were_cleared`.
- Public API unchanged (`feed`/`feed_into` as before). New dependency: unicode-width 0.2 (already in Cargo.lock via alacritty). Tool: `cargo run --release -p lb_term --example prof -- FILE [scrollback] [cols] [rows] [reps]`.
