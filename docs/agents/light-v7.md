# light, campaign 7 (v0.7.0): exact snapshots, cold scrollback, memory

- 2026-12-23 18:50 Read the brief, campaign, footprint-v4, hardening-v6, lb-term (snapshot, cold, counting, xterm, search, viewmap), lb-server pty/server/tree, lb-gui term/, lb-config, fuzz. Baseline binaries built from the tree while lb-term was still v0.6.0 (eee0886).
- New measuring tool `bench/footprint.py`: real `ladybirdd` in a temp HOME, RSS and physical footprint (proc_pid_rusage), panes empty or with 11,000 filled lines, spread over fresh servers; `soak` opens and closes batches.
- The 14 parked repros replayed against the v0.6.0 fuzzer: 10 fail its text oracle (27af 3a00 3d54 5379 5a1f 6ded 817c 831e c625 d11f, three of them, 3a00 6ded 831e, only on the second replay), 4 pass it already (049d 121b 2d25 4380).

- 2026-12-23 20:20 **Snapshots, what was wrong.** Three kinds of cause, fixed where they came from:
  - lost by the emitter: neighbouring cells that join when written left to right (two halves of flags, a skin tone after an emoji, an emoji after a joiner, in a row and across a soft wrap), kitty keyboard stacks of both screens, LS2/LS3 and the saved charset, title stack, `?1005`, `?1042` off, image numbers, placements without an anchor line, a pending single shift, output held by an open synchronized update, an escape sequence cut off by the attach;
  - not expressible as output (reasons in the module docs of `lb-term/src/exact.rs`): half a wide char in the last column, a soft wrap on the last screen row, a pending wrap on a row that already wraps, a cursor saved on the other screen. For these the snapshot starts with one OSC (`7711;snap=1`) that patches the difference between the replay and the original. It is only written when a replay is not already exact, applied only by `Terminal::feed_snapshot`, and ignored by plain `feed`, old clients, the web emulator and other terminals, which get what they got before;
  - bugs in the terminal itself, below.
- The strict check now used by the tests and the fuzzer: feed the snapshot, compare every cell, cursor, mode, image and the history (`Terminal::difference`), take a second snapshot and require the same bytes, then feed both terminals more output and compare again.
- Terminal bugs found on the way, also in v0.6.0:
  - scrolled back while a region below the top of the screen scrolls (a program with a fixed header): alacritty moved the view as if the history had grown, in the end past its start, and drawing panicked (index out of bounds). `Counting::hold_view` keeps the view on its lines.
  - a block selection dragged up and to the right within one column gave an inverted range and panicked in `selection_to_string`. `Terminal::selection_range` mends it.
  - after a change of width alacritty recycled rows without clearing them fully: colours of old lines showed in new blank cells (`compact::mark_written`).
  - a synchronized update that starts in the chunk the last one ended in did not finish a sequence left open before it until the update ended, so the result depended on how output was split.
  - the GUI attached with `feed_raw`, which skips images, blocks and line counting. It uses `feed_snapshot` now, also for a resync.
- Changed test expectations: `term_tests::sync_update_is_visible_and_snapshotted` (the snapshot now ends with the open update and the output it holds back; before, a client attaching in the middle of one lost that output); `fast_tests::run_case` skips the comparison with upstream vte while an update is open that cut off a sequence (the last fix above; the state after the update is still compared); `settings/rows.rs` search for "scrollback" finds two settings.
- 20:20 **Cold scrollback, new design** (`cold.rs`, `compact.rs`): alacritty's grid keeps the full limit and the feed path has no code for compression at all. When a pane has been quiet, `compact_step` moves the oldest rows, 256 at a time, into LZ4 blocks; the newest 128 to 383 rows stay. Rows come back when they are needed as rows (scrolling above them, folds, selections, a change of width); search, text, snapshots and copy mode decode without that. The server does it in the 2 s round of the scrollback flusher, the GUI on each pane's parse thread after 2 s of quiet. Setting `scrollback_compress` replaces `LB_COLD`; both apply it live.
- Mishap: a `sed` range of mine cut `fuzz/src/scrollback.rs` down to five lines. Restored in full from the listing in my own transcript, then rebuilt and rerun.
- 20:27 Lead's note on the workspace gates: fixed. `examples/scrollmem.rs` is rewritten for the new API, `examples/zz_dbg.rs` (my debugging leftover) is deleted, the lints in `exact.rs` and `fuzz/src/scrollback.rs` are fixed in the code, no `allow`. Seen at 20:26: `cargo clippy --workspace --all-targets -- -D warnings` finishes clean, `cargo test --workspace --no-run` builds everything.
- 20:45 **The allocator kept what compression freed.** With compression on, 20 full panes still showed 173 MiB, 34 MiB of it in use (`vmmap`). `malloc_zone_pressure_relief(NULL, 0)` returned 0 and changed nothing in every run, so the call is out again. malloc keeps those pages by policy and reads the policy only at start: `MallocSpaceEfficient=1` (what macOS gives its own daemons; `MallocLargeCache=0` does about the same). In a test program with 20 terminals, three runs each: 177.2/177.2/177.2 MiB by default, 46.6/46.0/47.4 with the setting; after dropping the terminals 177 against 10.5. `ladybirdd` now starts itself over once with it (`limits::use_lean_malloc`, same pid; panes do not inherit it, tested).
- Feed speed, CPU ms/MB, 8 MB of coloured build output, 80x24, median (lowest-highest):
  - compression off / on / off again (control), 30 rounds: new terminal 2.249 / 2.261 / 2.263, full history 2.175 / 2.172 / 2.172. At 160x48: 3.019 / 3.036 / 3.015 and 2.847 / 2.895 / 2.925. No difference, as expected: the feed path has no code for it.
  - malloc default / space efficient / no large cache / default again, 36 samples each: new 2.506 (2.225-4.269) / 2.558 (2.317-4.413) / 2.506 (2.324-3.613) / 2.486 (2.225-3.890); full 2.428 (2.147-3.884) / 2.370 (2.136-3.911) / 2.290 (2.152-3.492) / 2.399 (2.145-3.457). Within the spread; the lowest values say about 4% while a history grows for the first time.
  - Two wrong turns: the first `scrollmem` showed feeding 12-13% slower with compression on, before anything had been compressed, and runs in blocks showed the malloc setting 10-30% slower. Both went away with interleaved runs and a control. `scrollmem` now measures feeding in a pass of its own.
- What compression does cost (`scrollmem`, 9 runs, 80x24, then 160x48): compressing 9,728 rows 2.33 ms (2.10-2.85), 4.18 (3.52-5.31), the longest lock hold 0.11 ms (0.09-0.62), 0.21 (0.16-0.86); snapshot 6.32 -> 8.43 ms, 9.44 -> 13.42; search through everything 4.28 -> 9.07 ms, 8.90 -> 16.40; jump to the top 0 -> 2.90 ms, 6.12; the first 8 MB after a quiet spell 2.27 -> 3.37 ms/MB, 3.15 -> 4.67, that is 9 and 12 ms once, for the rows alacritty has to allocate again. **Decision: on by default.**
- Reading the figures: macOS leaves freed pages in RSS until it wants them, and does not always charge a reused page to the footprint again. So RSS hardly moves here, and in the soak the footprint of the panes open from the second round on is too low (also in the v0.6.0 run). The closed figures are the ones to compare.
- 20:49 **Raw memory figures** (`bench/footprint.py`; base = v0.6.0 terminal and server, new = compression only, lean = compression and the malloc setting, which is what ships). Other agents were building; load as printed.

```
bin=base size=80x24 lines=11000 runs=5 load=8.8
panes	fill	RSS MiB median (min-max)	footprint MiB	server CPU s
0	empty	    13.8 (9.1-13.9)	     5.3 (4.8-5.5)	0.01
1	empty	    14.6 (14.4-14.8)	     5.7 (5.6-5.9)	0.02
20	empty	    17.0 (16.9-17.4)	     8.2 (8.0-8.5)	0.05
100	empty	    26.5 (14.6-26.8)	    17.7 (17.6-17.9)	0.25
1	full	    35.5 (10.9-35.7)	    26.5 (26.4-26.9)	0.06
20	full	   418.7 (166.2-419.9)	   410.1 (409.1-411.0)	1.31
100	full	  1902.3 (60.5-2027.0)	  2018.3 (2015.3-2019.6)	7.03
bin=base size=160x48 lines=11000 runs=3 load=4.4
panes	fill	RSS MiB median (min-max)	footprint MiB	server CPU s
1	full	    69.4 (10.2-71.4)	    60.4 (48.7-61.5)	0.06
20	full	   835.3 (829.8-840.8)	   826.6 (821.1-832.1)	1.41
bin=base size=80x24 lines=11000 batch=10 image=False load=4.4
round 0 (1 idle pane): rss 14.6 footprint 5.7
round 1: open rss 216.7 footprint 207.7; closed rss 216.8 footprint 93.6
round 2: open rss 220.2 footprint 97.0; closed rss 220.2 footprint 66.5
round 3: open rss 221.0 footprint 67.2; closed rss 221.0 footprint 67.2
round 4: open rss 223.0 footprint 69.3; closed rss 223.0 footprint 69.3
round 5: open rss 225.4 footprint 71.6; closed rss 225.4 footprint 71.6
round 6: open rss 227.5 footprint 73.7; closed rss 227.5 footprint 73.7
round 7: open rss 228.2 footprint 74.4; closed rss 228.2 footprint 74.4
round 8: open rss 228.4 footprint 74.7; closed rss 228.4 footprint 74.7
round 9: open rss 228.4 footprint 74.7; closed rss 228.4 footprint 74.7
round 10: open rss 228.4 footprint 74.7; closed rss 228.4 footprint 74.7
bin=base size=80x24 lines=100 batch=10 image=True load=5.2
round 0 (1 idle pane): rss 14.6 footprint 5.7
round 1: open rss 40.2 footprint 31.2; closed rss 40.3 footprint 12.4
round 2: open rss 43.5 footprint 15.7; closed rss 43.5 footprint 15.7
round 3: open rss 45.2 footprint 17.3; closed rss 45.2 footprint 17.3
round 4: open rss 45.5 footprint 17.6; closed rss 45.5 footprint 17.6
round 5: open rss 45.7 footprint 17.8; closed rss 45.7 footprint 17.8
round 6: open rss 48.1 footprint 20.2; closed rss 48.1 footprint 20.2

bin=base set=[] size=160x48 lines=11000 runs=3 load=8.5
panes	fill	RSS MiB median (min-max)	footprint MiB	server CPU s
1	empty	    17.0 (17.0-17.0)	     8.1 (8.0-8.1)	0.02
20	empty	    25.0 (24.9-25.1)	    16.0 (16.0-16.2)	0.06

bin=new set=[] size=80x24 lines=11000 runs=5 load=18.2
panes	fill	RSS MiB median (min-max)	footprint MiB	server CPU s
0	empty	    14.2 (14.1-14.6)	     5.5 (5.4-5.9)	0.02
1	empty	    14.9 (14.8-15.1)	     5.8 (5.7-6.0)	0.02
20	empty	    17.2 (17.0-17.5)	     8.0 (8.0-8.3)	0.09
100	empty	    26.0 (25.8-26.2)	    16.8 (16.7-17.0)	0.39
1	full	    35.8 (16.2-36.2)	     9.9 (9.9-10.0)	0.10
20	full	   422.9 (246.5-424.3)	   172.6 (172.1-172.8)	1.54
100	full	  1510.0 (1157.0-2053.8)	  1032.2 (1030.8-1034.5)	9.66

bin=lean set=[] size=80x24 lines=11000 runs=5 load=10.4
panes	fill	RSS MiB median (min-max)	footprint MiB	server CPU s
0	empty	    14.0 (13.9-14.2)	     3.5 (3.5-3.6)	0.03
1	empty	    14.7 (14.5-14.8)	     3.7 (3.7-3.8)	0.03
20	empty	    16.9 (16.8-16.9)	     5.9 (5.8-5.9)	0.05
100	empty	    25.7 (25.6-25.8)	    14.2 (14.1-14.3)	0.19
1	full	    35.8 (35.6-35.9)	     5.2 (5.0-5.2)	0.06
20	full	   422.6 (422.2-423.1)	    36.2 (34.8-37.8)	1.39
100	full	  2043.5 (117.1-2047.6)	   167.8 (163.2-170.9)	7.62

bin=lean set=[] size=160x48 lines=11000 runs=3 load=4.6
panes	fill	RSS MiB median (min-max)	footprint MiB	server CPU s
1	empty	    17.1 (17.0-17.2)	     4.0 (4.0-4.0)	0.02
20	empty	    24.7 (24.6-24.8)	    11.6 (11.5-11.6)	0.07
1	full	    67.6 (67.0-73.2)	     6.5 (6.4-6.6)	0.11
20	full	   485.5 (40.0-840.7)	    68.5 (65.0-70.8)	1.54

bin=lean set=['scrollback_compress=false'] size=80x24 lines=11000 runs=3 load=6.1
panes	fill	RSS MiB median (min-max)	footprint MiB	server CPU s
1	full	    35.6 (35.6-35.7)	    23.6 (23.5-23.7)	0.07
20	full	   417.7 (414.4-418.2)	   404.5 (404.1-406.0)	1.19

bin=lean set=[] size=80x24 lines=11000 batch=10 image=False load=5.5
round 0 (1 idle pane): rss 14.5 footprint 3.8
round 1: open rss 216.3 footprint 204.3; closed rss 216.3 footprint 4.9
round 2: open rss 218.2 footprint 5.1; closed rss 218.2 footprint 4.9
round 3: open rss 218.6 footprint 5.1; closed rss 218.6 footprint 5.0
round 4: open rss 218.7 footprint 5.0; closed rss 218.7 footprint 5.0
round 5: open rss 219.3 footprint 5.5; closed rss 219.3 footprint 5.0
round 6: open rss 219.3 footprint 5.0; closed rss 219.3 footprint 5.0
round 7: open rss 219.4 footprint 5.0; closed rss 219.4 footprint 5.0
round 8: open rss 219.4 footprint 5.0; closed rss 219.4 footprint 5.0
round 9: open rss 219.4 footprint 5.0; closed rss 209.2 footprint 6.1
round 10: open rss 214.8 footprint 10.7; closed rss 214.8 footprint 6.1

bin=lean set=[] size=80x24 lines=11000 batch=10 image=False load=6.5
round 0 (1 idle pane): rss 14.7 footprint 3.6
round 1: open rss 216.3 footprint 204.2; closed rss 216.3 footprint 4.8
round 2: open rss 216.6 footprint 5.0; closed rss 216.6 footprint 4.8
round 3: open rss 216.8 footprint 4.8; closed rss 216.8 footprint 4.8
round 4: open rss 217.2 footprint 5.0; closed rss 217.2 footprint 4.8
round 5: open rss 217.6 footprint 5.2; closed rss 217.6 footprint 4.8
round 6: open rss 217.6 footprint 4.8; closed rss 217.6 footprint 4.8
round 7: open rss 217.6 footprint 4.8; closed rss 217.6 footprint 4.8
round 8: open rss 217.6 footprint 4.8; closed rss 217.6 footprint 4.8
round 9: open rss 217.6 footprint 4.8; closed rss 217.6 footprint 4.8
round 10: open rss 218.2 footprint 5.4; closed rss 218.2 footprint 4.8
round 11: open rss 218.9 footprint 4.8; closed rss 218.9 footprint 4.8
round 12: open rss 218.9 footprint 4.8; closed rss 218.9 footprint 4.8
round 13: open rss 219.1 footprint 5.0; closed rss 219.1 footprint 4.8
round 14: open rss 219.1 footprint 4.8; closed rss 219.1 footprint 4.8
round 15: open rss 219.1 footprint 4.8; closed rss 219.1 footprint 4.8
round 16: open rss 219.1 footprint 4.8; closed rss 219.1 footprint 4.8
round 17: open rss 219.3 footprint 5.0; closed rss 219.3 footprint 4.8
round 18: open rss 219.3 footprint 4.8; closed rss 219.3 footprint 4.8
round 19: open rss 219.3 footprint 4.8; closed rss 219.3 footprint 4.8
round 20: open rss 219.3 footprint 4.8; closed rss 219.3 footprint 4.8
round 21: open rss 219.3 footprint 4.8; closed rss 219.3 footprint 4.8
round 22: open rss 219.3 footprint 4.8; closed rss 219.3 footprint 4.8
round 23: open rss 219.3 footprint 4.8; closed rss 219.3 footprint 4.8
round 24: open rss 219.3 footprint 4.8; closed rss 219.3 footprint 4.8
round 25: open rss 219.3 footprint 4.8; closed rss 219.3 footprint 4.8

bin=lean set=[] size=80x24 lines=100 batch=10 image=True load=4.7
round 0 (1 idle pane): rss 14.6 footprint 3.7
round 1: open rss 39.8 footprint 26.6; closed rss 39.8 footprint 3.9
round 2: open rss 40.1 footprint 4.1; closed rss 40.1 footprint 4.0
round 3: open rss 40.4 footprint 4.3; closed rss 40.5 footprint 4.0
round 4: open rss 40.5 footprint 4.0; closed rss 40.5 footprint 4.0
round 5: open rss 40.5 footprint 4.0; closed rss 40.5 footprint 4.0
round 6: open rss 40.5 footprint 4.1; closed rss 40.5 footprint 4.0
round 7: open rss 40.5 footprint 4.0; closed rss 40.5 footprint 4.0
round 8: open rss 40.7 footprint 4.1; closed rss 40.7 footprint 4.1
round 9: open rss 40.7 footprint 4.1; closed rss 40.7 footprint 4.1
round 10: open rss 40.7 footprint 4.1; closed rss 40.7 footprint 4.1
```

  Server CPU for the same output, base against lean: 20 full panes 1.31 and 1.39 s, 100 full 7.03 and 7.62 s; at 160x48 1.41 and 1.54 s. One median each under different load, so read it as "up to about a tenth more", which includes compressing everything.
- `scrollmem` as first run (its two feed rows are the misleading ones explained above):

```
log.txt: 8.0 MB, 80x24, 10000 lines of scrollback, 9 runs; 9728 of 10000 rows compressed to 0.23 MB
CPU time                                            plain                   compressed
feed, new terminal [ms/MB]               2.58 (2.33-3.12)             2.89 (2.41-5.73)
feed, full history [ms/MB]               2.29 (2.18-2.72)             2.60 (2.22-2.95)
compress the history [ms]                0.01 (0.01-0.01)             2.33 (2.10-2.85)
longest step of that [ms]                0.01 (0.01-0.01)             0.11 (0.09-0.62)
snapshot [ms]                            6.32 (6.24-6.46)             8.43 (8.31-8.74)
search everything [ms]                   4.28 (4.23-4.46)             9.07 (8.49-9.27)
feed, after idling [ms/MB]               2.27 (2.18-2.54)             3.37 (2.97-4.06)
jump to the top [ms]                     0.00 (0.00-0.00)             2.90 (2.71-3.02)
feed, idling every 64 KiB [ms/MB]             3.38 (2.71-3.56)             8.90 (8.62-9.03)

log.txt: 8.0 MB, 160x48, 10000 lines of scrollback, 9 runs; 9728 of 10000 rows compressed to 0.28 MB
CPU time                                            plain                   compressed
feed, new terminal [ms/MB]               3.05 (2.66-4.33)             3.65 (2.69-4.97)
feed, full history [ms/MB]               3.18 (2.29-4.43)             3.50 (2.23-4.48)
compress the history [ms]                0.01 (0.01-0.02)             4.18 (3.52-5.31)
longest step of that [ms]                0.01 (0.01-0.02)             0.21 (0.16-0.86)
snapshot [ms]                           9.44 (9.02-10.31)          13.42 (13.02-14.12)
search everything [ms]                  8.90 (8.23-10.29)          16.40 (15.58-24.14)
feed, after idling [ms/MB]               3.15 (2.27-4.40)             4.67 (4.40-5.67)
jump to the top [ms]                     0.00 (0.00-0.01)             6.12 (5.00-7.04)
feed, idling every 64 KiB [ms/MB]             3.58 (3.22-5.32)             9.54 (9.41-9.89)
```
- Checked who else reads a snapshot: `lb attach` drops OSC 7711 (allowlist), imports go through `sanitize_snapshot` (no OSC at all), the web client ignores it (new test in lb-web tests/oracle.rs), the GUI and a restoring server use `feed_snapshot`.
- The GUI on 0.6.0 attached with `feed_raw`, which knows no images: a snapshot with one image gave 0 placements, `feed_snapshot` gives 1.
- New tests: lb-term view and lower scroll region, block selection in every direction, colours after a width change, neighbours that would join, update behind an update, image numbers and unfinished DCS, client with another scrollback limit, folds over frozen rows; lb-server tests/memory.rs (compression in a real server: 22.6 MiB plain, 5.9 compressed, same capture, search and attach; malloc setting not inherited); lb-gui `quiet_panes_compress_old_scrollback`.
- `fuzz/known/snapshot` is empty: its 14 files moved to `fuzz/corpus/snapshot`, plus 13 new `regress-*` there, 5 in `fuzz/corpus/cold` and 2 in `fuzz/corpus/term_feed`.
- `cargo test --workspace --no-fail-fast`, 20:48: 1776 passed, 0 failed, 26 ignored (none by me); conformance 837 of 837 cases, suite unchanged. `cargo clippy --workspace --all-targets -- -D warnings`: clean. rustfmt check of my files: clean.
- Fuzz before the last change (limit of the exact part 256 -> 64 MiB): snapshot 400 s, 2,180,007 executions, 0 crashes; cold 400 s, 126,069 executions, 0 crashes.
- 20:57 The runs on what was to be the final code found more: snapshot 420 s, 3,519,321 executions, 0 crashes; feed_split 130 s, 2,174,469, 0; graphics 130 s, 1,868,975, 0; **cold 420 s, 190,317, 3 crashes; term_feed 130 s, 1,465,173, 9 crashes.**
  - cold (2): the plain terminal was the wrong one. A wider screen can leave the cursor in column 0 with a wrap pending; the next character scrolls, but `Counting::input` only looked for that in the last column and did not count the line dropped from a full scrollback. All absolute line numbers after it were one too low. Older than this version. Fixed, `lines_are_counted_after_a_wrap_pending_in_column_0`.
  - cold (1): alacritty's `line_to_string` adds the wrapped wide char to a selection that ends on the blank before it, but takes it from `line - 1` instead of `line + 1`: a wrong character in the clipboard, and on the oldest line one from a row that is no longer stored. Also older. `Terminal::selection_text` does it itself now (`bounds_text`), `selection_ending_before_a_wrapped_wide_char`.
  - term_feed (9, one kind): the target compares with upstream vte unless the input has images, and did not recognise an image command whose `ESC` and `_` have an ignored byte or a control between them (`ESC 0xD2 _G...`). A gap in the check, not in the terminal: `differential_ok` finds these by parsing now instead of searching for the bytes.
- 21:00 `cargo test --workspace --no-fail-fast` again, with the fixes above: 1777 passed, **1 failed**: lb_cli mcp.rs `tools_end_to_end` ("working" instead of "failed"), 0 of 8 when repeated. Not from this work: `parse_turn` lets `drain` go on before it publishes the status it found, so `on_exit` can come first and the older "working" stays, for good. Same code in 0.6.0. Shown by a 20 ms sleep before the publishing (removed again): the new tests/exit_status.rs then failed with 325 wrong answers for 320 panes, and passed with the sleep still there once `store_status` ignores such a status after the exit. Without the sleep it never failed (3 runs), so the test alone would not catch it every time.
- 21:13 Fuzz on the final lb-term: every corpus file of snapshot (248), cold (17), term_feed (40), graphics (4) and feed_split (2) replays; cold twice 400 s, 179,587 and 179,529 executions, 0 crashes; snapshot 200 s, 1,797,136, 0; term_feed 200 s, 1,872,096, 0.
- 21:20 Final build, confirming the figures above (the malloc setting, compression and all fixes):

```
bin=fin set=[] size=80x24 lines=11000 runs=3 load=4.3
panes	fill	RSS MiB median (min-max)	footprint MiB	server CPU s
0	empty	    13.9 (13.9-14.0)	     3.5 (3.5-3.5)	0.03
1	empty	    14.7 (14.7-14.8)	     3.8 (3.7-3.8)	0.03
20	empty	    16.9 (16.8-17.1)	     5.7 (5.6-5.7)	0.06
1	full	    35.8 (35.8-35.9)	     5.1 (5.0-5.1)	0.10
20	full	   422.8 (422.5-423.0)	    35.8 (35.4-37.6)	1.43

log.txt: 8.0 MB, 80x24, 10000 lines of scrollback, 9 runs; 9728 of 10000 rows compressed to 0.23 MB
CPU time                                              plain               compressed
feed, new terminal [ms/MB]                 2.24 (2.23-2.44)         2.27 (2.22-6.19)
feed, full history [ms/MB]                 2.16 (2.14-2.18)         2.17 (2.14-2.87)
compress the history [ms]                  0.01 (0.01-0.01)         2.14 (2.10-2.20)
longest step of that [ms]                  0.01 (0.01-0.01)         0.10 (0.09-0.10)
snapshot [ms]                              6.29 (6.17-6.57)         8.40 (8.32-8.69)
search everything [ms]                     4.40 (4.20-4.53)         8.99 (8.86-9.38)
feed, after idling [ms/MB]                 2.33 (2.22-2.53)         3.17 (3.04-3.51)
jump to the top [ms]                       0.00 (0.00-0.00)         2.73 (2.65-2.92)
feed, idling every 64 KiB [ms/MB]          3.25 (2.73-3.63)         8.83 (8.59-8.95)

log.txt: 8.0 MB, 160x48, 10000 lines of scrollback, 9 runs; 9728 of 10000 rows compressed to 0.28 MB
CPU time                                              plain               compressed
feed, new terminal [ms/MB]                 2.44 (2.36-2.83)         2.42 (2.35-2.61)
feed, full history [ms/MB]                 2.22 (2.15-2.36)         2.24 (2.16-2.29)
compress the history [ms]                  0.01 (0.01-0.02)         3.96 (3.50-4.48)
longest step of that [ms]                  0.01 (0.01-0.02)         0.19 (0.16-0.21)
snapshot [ms]                             9.29 (8.98-10.01)      13.24 (12.98-13.30)
search everything [ms]                     8.84 (8.61-9.13)      15.72 (15.20-16.71)
feed, after idling [ms/MB]                 2.91 (2.26-3.98)         4.62 (4.37-4.85)
jump to the top [ms]                       0.00 (0.00-0.01)         5.95 (5.14-6.41)
feed, idling every 64 KiB [ms/MB]          3.61 (3.14-4.58)         9.48 (9.39-9.55)
```
- 21:20 `cargo test --workspace --no-fail-fast`: 1779 passed, 0 failed, 26 ignored; conformance 837 of 837. `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- **Not done or not measured.**
  - The app's own memory: its panes compress the same way (tested), but no figures were taken, and it keeps macOS's usual malloc, which in the test program held on to 177 of 413 MiB. Starting an app bundle over is not the small step it is for the server.
  - `malloc_trim` on Linux (glibc): compiled and linked (see 21:26), not run or measured. Measured later, see the end of this file.
  - Panes at 100 were measured at 80x24 only.
  - A stale attention state after an exit (docs/CONTRACT-CHANGES.md, last `[light -> assurance]` entry): found by reading, not shown.
- 21:22 For the release agent: **I am not editing the exit races, they are yours.** Already in the tree since 21:12: `store_status` in lb-server server.rs (a status found by a parse is ignored once the pane has an exit code) and tests/exit_status.rs. Untouched: the order in `parse_turn` itself, and `attention::publish`, which has the same order without a guard (read, not reproduced). From here I only touch lb-server limits.rs, the glibc lines in docs/ARCHITECTURE.md, and this log.
- 21:26 Correction: I had written that the glibc call was "not compiled on this Mac", as if it could not be. I had not tried. The Linux targets and zig are installed, and `cargo build -p lb_server --bin ladybirdd --target aarch64-unknown-linux-gnu` (rustup's stable, zig as C compiler and linker, offline) builds without warnings; the program imports `malloc_trim@GLIBC_2.17`. Running and measuring it takes a Linux system. The only one here would be a Docker container, which this campaign keeps agents away from. `packaging/linux/live/run.sh` is the place to do it.
- **My mistake, found by the lead:** at 19:01 I ran `lb api` from the 0.6.0 baseline folder without a temporary HOME and LADYBIRD_HOME, to look up method names. `lb api` starts a server when none runs, so a baseline `ladybirdd` ran on the user's real `~/.ladybird` until the lead stopped it. It would have restored the sessions saved there and gone on saving. I have not looked into that folder, so I cannot say what it changed. My transcript has no other such call; the measurements and tests all used temporary homes.

## `malloc_trim` on Linux, measured by the release agent (2026-12-23)

Release build for aarch64 Linux (glibc 2.28 and later), run in the local image `ladybird-live:aarch64` (Debian
13, glibc 2.41) in Docker on the Apple M4 with `--network none`. `bench/footprint.py mem --fill full --close`:
80x24, 11,000 lines printed into 10,000 of scrollback; RSS and PSS of `ladybirdd` from
`/proc/PID/smaps_rollup`, MiB, median (lowest-highest). "No trim": the same binary with `malloc_trim` replaced
through `/etc/ld.so.preload` by one that does nothing; the other runs used a preload that calls the real one. Both
logged their calls, and every call to the real one returned 1 (memory given back). The program has no switch.
"Not compressed" is `scrollback_compress = false`, which is the state before compression.

| Panes | Runs | RSS, trim | PSS, trim | RSS, no trim | PSS, no trim |
|---|---|---|---|---|---|
| 20, not compressed, open | 5 | 394.1 (386.7-394.6) | 389.5 (385.1-391.2) | 388.0 (387.8-395.3) | 386.2 (386.1-390.1) |
| 20, not compressed, closed | 5 | 11.8 (11.0-14.6) | 9.7 (9.4-12.9) | 313.4 (131.0-359.4) | 311.8 (127.9-357.9) |
| 1, compressed, open | 3 | 9.0 (9.0-9.2) | 7.4 (7.4-7.5) | 12.9 (12.6-14.6) | 11.2 (11.0-12.9) |
| 1, compressed, closed | 3 | 9.4 (8.4-11.8) | 7.5 (6.7-8.1) | 16.0 (13.2-18.0) | 12.1 (11.4-13.8) |
| 20, compressed, open | 5 | 41.8 (37.2-44.3) | 37.9 (35.6-40.1) | 369.7 (355.3-382.9) | 368.0 (353.7-380.9) |
| 20, compressed, closed | 5 | 11.6 (10.4-12.4) | 9.4 (8.3-10.2) | 314.6 (264.9-323.3) | 311.6 (263.9-318.9) |
| 100, compressed, open | 3 | 149.2 (148.7-151.4) | 147.5 (147.0-149.4) | 1876.5 (1569.0-1900.0) | 1874.8 (1566.9-1898.2) |
| 100, compressed, closed | 3 | 14.0 (12.6-16.4) | 11.9 (10.5-12.4) | 1472.5 (1070.5-1667.8) | 1470.1 (1068.9-1666.1) |

- Without the call, compression has next to no effect on Linux: glibc keeps the freed rows between live ones. The call
  stays.
- Found on the way: panes closed after a rest stayed in memory in full, on macOS and Linux, and in 0.6.0 too. The
  status loop kept its list of panes while it waited. Fixed in `ticker` (server.rs), with a test in
  `tests/memory.rs`. The figures above are with the fix; before it, 20 closed panes stayed at 395 MiB.
