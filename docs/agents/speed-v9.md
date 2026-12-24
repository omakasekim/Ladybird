# speed, campaign 9 (v0.9.0)

Row: lb-term, lb-gui `render/`, benches. Machine shared with three other agents; times are medians of
alternating runs of old and new, instruction counts come from `proc_pid_rusage`.

## Goal 1: snapshots

Cause of the 0.8.0 loss: `squeezed(c)`, a width lookup, ran for every cell. Guarding that alone took
37,886 instructions per row to 33,420 (0.7.1: 32,313), about 80% of the loss. The rest of the gain is
new: plain runs are copied in 32-cell chunks, `joins`/`replays` leave early, numbers and links are
written without `format!` or String copies. The bytes are the same as in 0.8.0: 3 x 250,000 random
programs and 318 corpus files, hot and compressed, 0 different.

| Instructions per row | 0.7.1 | 0.8.0 | now |
|---|---:|---:|---:|
| snapshot, plain | 32,313 | 37,886 | 7,362 |
| snapshot, colour | 43,230 | 49,492 | 16,279 |
| snapshot, Unicode | 31,935 | 34,608 | 23,437 |
| snapshot, links | 22,741 | 23,854 | 8,558 |
| snapshot, compressed | 54,995 | 61,252 | 28,030 |
| text | 6,680 | 6,680 | 3,717 |
| search | 34,698 | 34,699 | 3,162 |

Time, 10,000 rows of 200 columns, 0.8.0 to now, medians of 41: plain 15.03 to 3.00 ms, colour 23.56 to
9.21, Unicode 17.95 to 12.41, links 10.21 to 3.38. Medians of 21: text 2.86 to 2.00 ms, search 10.39 to 1.33;
compressed 7.29 to 6.36 and 22.52 to 5.91. Reading Unicode as text is unchanged (4.37 / 4.32).

## Goal 2: the system, measured on 0.8.0

- Start-up offscreen (with a simulated 20 ms window): 26.69 / 26.83 / 25.64 ms.
- Key to frame under a 90 MB/s flood: p50 1.12 ms, p90 1.68, p99 3.46, max 8.00.
- Feed and render of 100 MiB mixed output: 113 MiB/s.
- Server footprint, 1/20/100 panes: empty 3.8/7.0/15.5 MiB; 11,000 lines each 6.4/39.6/168.5 MiB.
- Costs chosen and cut: snapshots, reading and searching scrollback, the browser's parser.
- After, alternating with 0.8.0 on a quieter machine:
  - Start-up 31.07 to 26.82 ms (medians of 5, both range from 25 to 34: no gain claimed).
  - Mixed output with frames 292 to 293 MiB/s; frame p50 1.30 to 1.25 ms. Unchanged.
  - Feeding, MB/s: plain 434/434, colour 328/327, Unicode 214/215, TUI 392/398, links 150/153, images
    1221/1217. Unchanged.
  - Server, idle CPU over 10 s with 1/20/100 panes: 0.00% (one reading of 0.10% on 0.8.0).
  - Server footprint, one run each: empty 3.7/5.9/13.8 to 3.9/6.0/14.5 MiB; 11,000 lines 4.9/35.8/159.9 to
    5.0/36.5/156.3 MiB. CPU to fill 100 panes 5.54 to 4.74 s.
  - Window, new tree only (`perfbench::pane_memory`), 1/20/100 panes with 11,000 lines: 152/252/466 MiB just
    drawn, 136/141/228 after old lines are compressed.
  - Key to frame under an 80 MiB/s flood, 3 alternating runs of 5 s: p50 1.13 to 1.14 ms, p99 2.12 to 1.94.
    Unchanged.
- Not measured: idle CPU of the window; memory of the window on 0.8.0.

## Search (`search.rs`, new `needles.rs`)

Rows without any string a match must start with are skipped. Comparing with 0.8.0 found:
- My first version could run forever: more ranges end in the blank a wide char leaves. Fixed.
- 0.8.0 has the same hang (search in a block, and `hello|WORLD|한글` over a random screen). Fixed;
  `tests/search_rows.rs` does not end on 0.8.0.
- 0.8.0 found `^error` only on the first line searched. Such patterns now go line by line.

The comparison (search, snapshot, text, hot and compressed) with 20,000 more random programs: no match
lost; the extra ones are `^` patterns, runs of blanks, and one ` 🏽` that is in the text. A run of blanks can be
divided into pairs one cell further on. Snapshots differ only through reach's protected-cell fix: with
grapheme.rs and rect.rs of 0.8.0, 0 of 15,000 differ.

## Cancelled strings (from the lead)

CAN and SUB now drop an OSC or DCS. Two conformance cases (840 in all) and a scanner test. The differential test
gets the cancelled strings blanked for upstream, so it still compares 4,840 of 6,000 cases (0.8.0: 4,847; floor
4,800). `fork_semantics` also counts sixel images, which move our cursor only: a new random input had one.
Open: the browser client uses upstream vte and still carries out a cancelled title or link.

## Goal 3: speed check

`bench/limits` (`lb_limits`), docs/speed.md. Five runs in a row, load 3 to 5: exit 0, every case within 0.1%. With
0.7.1's figures as limits, 0.8.0 ends with 1 (five cases, 5% to 17%). Search without the row filter: +1005%, exit 1.
Putting the 0.8.0 lookup back at its place is not caught any more: hardly any cell gets there now. macOS only;
elsewhere it ends with 2. The figures belong to one compiler version and one kind of processor.

## Goal 4: browser client

Runs of ASCII and common wide chars skip the per-char path (`lb-web/src/runs.rs`, `emu.rs`).
WASM under Node, MB/s, medians of 9, 0.7.1 / 0.8.0 / now: plain 59 / 59 / 226, colour 78 / 74 / 100,
TUI 97 / 93 / 144, Unicode 72 / 72 / 77. Same result as the plain parser on 4,000 random streams in
four piece sizes; oracle passes. `dist/` was rebuilt: unchanged since the build that reach's 211 browser checks ran on.

## Final checks

- `cargo test --workspace`: 87 groups, 2,822 passed, 0 failed, 33 ignored; conformance 840 cases; goldens included.
- `cargo clippy --workspace --all-targets -- -D warnings`: clean. rustfmt clean on the changed files.
- `lbfuzz`, 35 s each: term_feed 821,156, snapshot 508,790, cold 17,161 runs, 0 new crashes.
- `~/.ladybird/state.json` still Dec 24 10:02.
