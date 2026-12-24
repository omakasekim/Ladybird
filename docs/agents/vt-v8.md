# vt (v0.8.0) log

- Baseline taken before any change: `feed` bench binary kept outside the repository for interleaved
  before/after runs.
- No xterm, esctest or ctlseqs on this Mac and no network: the outside checks are vim's libvterm and
  @xterm/headless from the local npm cache, both headless. Neither is xterm.
- Design: state in `xterm::State`; `margins.rs` (left/right margins, reverse wraparound), `rect.rs`
  (protection, selective erase, rectangles), `charset.rs` (UK and national sets). Protection is the one flag
  bit alacritty leaves free (0x8000). Parser: one new hook, `RunHandler::ext(Ext)`.
- Implemented in lb-term, with DECCKSR's request id, `rgbi:` colours and more than 16 OSC parameters.
- Snapshots: margins, protection, sets and modes are in the byte stream; saved national sets, rows wrapped at
  a margin and XTSAVE'd modes are in the exact part, after the old fields, so an older reader still reads it.
- Conformance cases of these features now check xterm's behaviour instead of the fallback.
- Outside check, vim 9.1's libvterm (margins, IL/DL, ICH/DCH, SU/SD, DECIC/DECDC, DECSCA, DECSED/DECSEL), random
  programs on a 20x6 screen: 2976 of 3000 screens are the same. The other 24 are libvterm's own choices: it scrolls
  on LF/RI outside the side margins (21), CUB passes the left margin (2), CUD passes the bottom margin (1). It also
  never wraps at the right margin, sends CR to column 1, keeps the column after IL/DL, and ignores ICH/DCH outside
  the top and bottom margins; the programs avoid those.
- Outside check, @xterm/headless 6.0.0 (national sets, DECIC/DECDC, DECSCA, mode 45 over a wrapped line): 4000
  random programs, the same up to three glyphs: it has `ij` (two letters) and `f` for the Dutch ĳ and ƒ, and `_`
  instead of a blank in DEC line drawing.
- Changed expectations in the conformance suite: every case that asserted the old fallback of a function that
  exists now (margins, protection, rectangles, columns, reverse wrap, saved modes, national sets, DECRQM
  42/45/69, DECRQSS `s`, colour specs, DECCKSR) asserts what xterm or the DEC manual says instead. One new case
  for the sets that are still ignored. 838 cases, 5 known failures left (15 before).
- Fuzzing, first round: `term_feed` reported 70 inputs with one cause, in the harness: an unfinished OSC was
  completed by the harness after `fork_semantics` had answered. It now counts an unfinished OSC as finished.
- `cold` found a bug that v0.7.1 has too (the input fails there as well): ED 2 with a full scrollback left images on
  the first rows of the screen, because the pushed lines were counted before the images were looked up. Fixed in
  `counting.rs::clear_screen`; `clear_screen_with_a_full_scrollback` failed before the fix. Both inputs are in the
  corpus.
- Plain text, old and new binary in turn (`examples/throughput`, 64 MiB of random ASCII lines): 46.59 against 46.63
  billion instructions, median 9.16 against 9.13 billion cycles. Wall-clock medians of 25 runs were 391 and
  375 MB/s, best 479 and 474, on a busy machine (load 5 to 11), so they say little.
- Browser client: agent web made it notice these functions and ask for a snapshot; nothing ported from here.
- `snapshot` found a second old bug (v0.7.1 has it through DCH): a flag or keycap squeezed into one column with
  autowrap off, then moved into the row, was replayed two columns wide and overwrote its neighbour. Only the plain
  replay was wrong (other terminals, `lb attach`), not the exact one. Fixed with `Emitter::put_by_shifting`;
  `a_cluster_without_room_keeps_its_neighbours` failed before.
- `snapshot` found a third (v0.7.1 fails on the same input): with a cursor saved in DECOM and a wrap pending, the
  char that brings the wrap back was printed after `CSI ? 6 l`, so at the top left. Again only in the plain replay.
  `saved_pending_wrap_in_origin_mode` failed before.
- Tests against broken code, in a scratch copy: cold storage dropping the protection bit, SGR 0 dropping it, each of
  the three new exact fields, mode 69 in the snapshot, forgetting wrapped rows, the column check: each made at
  least one test fail. Cutting a protected wide char at the edge of a selective erase was not noticed at first;
  `a_protected_wide_char_is_not_cut` is there for it now. The colour length and the OSC parameters are covered by
  conformance cases that were known failures.
- Left as it was: a pane restored or restarted after its program died keeps that program's modes (scroll region,
  mouse, and now margins) until something resets them (lb-server).
- Final runs: lb_term 377 passed, conformance 838 cases, lb_web oracle passes. Whole workspace: 2712 passed, 1
  failed: `fleet::check::tests::an_orphan_is_stopped_only_while_it_holds_the_log` (lb-server, a file lock), which
  passes alone; not touched from here.
- Fuzzing the final build: `snapshot` 420 s (5.1 million inputs), `cold` 240 s, `feed_split` 120 s, `snapshot` with
  4 KiB inputs 240 s, `graphics` 60 s, `bidi_rows` 45 s: no new crashes. `term_feed` 120 s: one.
- That one is open and in the harness (agent proof's): v0.7.1 fails on it too. A synchronized update, an OSC 133 mark
  and a `CSI ? 2026 h` with a stray byte in it, all in one chunk. lb_term splits its input at the mark, the
  reference does not, and vte does not recognise such a sequence inside a buffered update. With a chunk that ends
  after the mark both agree. Not in the corpus, because `corpus_replays_clean` would fail. Input (hex, the first four
  bytes are the header):
  `1b5b3f3f1b5b3f32303236681b5b3f323032366c1b5d3133333b44071b5b3fd13230323668`
