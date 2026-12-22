# fidelity (v0.3.0)

Owner: lb-term snapshot gaps, the open SECURITY.md items, the dependency audit. Headless only. Nothing was opened on screen.

## 1. Snapshot fidelity (crates/lb-term/src/snapshot.rs)
- All 37 v0.2.0 repros in fuzz/known/snapshot fail at the start of this round. There are two root causes:
  - **Pending wrap on a soft-wrapped row** (30 repros). RI, CSI T and ESC 8 leave the cursor's pending wrap on a row that has WRAPLINE. To recreate the pending wrap, the snapshot rewrote that row's last cell, and the rewrite cleared WRAPLINE. Now `pending_wrap_via_steps` rewrites the last cell of a neighbouring row instead and steps to the target with RI (from below) or LF (from above). Both keep the pending wrap. The rows stepped through must not scroll, and in origin mode they stay inside the region. When the cursor equals the saved cursor, a bare ESC 8 is used.
  - **ICH pushes a wide char into the last column** and its spacer off the row (7 repros). No write can place a wide char there. Now `wide_at_end` writes it one column early, inserts a blank before it (ICH 1), and rewrites the clobbered cell.
- Fuzzing found more classes. These are fixed:
  - A tab mark on a wrapped row's last cell, including a tab over a wide char's spacer. The mark is put back after the wrap with ESC 7 / CUU / tab / ESC 8, and the saved cursor is then always re-emitted.
  - A tab-marked orphan spacer. It is now replayed as a blank.
  - Narrow clusters left in the last column with DECAWM off. They are written with `?7l`/`?7h` around them, both in rows and in pending-wrap rewrites.
  - Unpaired regional indicators side by side. Written left to right they would pair into a flag, so the run is written right to left. In the last column the indicator goes over a blank placeholder with autowrap off.
  - A cursor and saved cursor at the same pending point but with different pens or links: ESC 8, then the pen and link are set.
- Tests:
  - lb-term snapshot_tests, 8 new: `pending_wrap_on_a_wrapped_row_keeps_the_wrap`, `wide_char_pushed_into_the_last_column_survives`, `pending_wrap_reached_from_the_row_above`, `tab_mark_on_a_wrapped_last_cell_survives`, `narrow_cluster_written_without_autowrap_stays_narrow`, `unpaired_regional_indicators_side_by_side_do_not_join`, `unpaired_regional_indicators_at_a_wrapped_row_end` and `tab_over_a_wide_spacer_at_a_wrapped_row_end`. They compare cell by cell, flags included.
  - Corpus: fuzz/corpus/snapshot grew from 38 to 194 files: the 37 old repros plus 119 found and fixed this round. `corpus_replays_clean` replays all of them.
- Fuzz (lbfuzz snapshot, nice 19, 1 job, 300 s each):

  | Run | Execs | Failures | Result |
  |---|---|---|---|
  | r1 | 4.97M | 26 | All fixed. |
  | r2 | 4.25M | 13 repros | 9 fixed. |
  | r3 | 4.75M | 972 | Seeded with the parked repros, so nearly all were mutations of them. 52 were new and are fixed. |
  | r4 | 5.62M | 17 | Without parked seeds. All fixed. |
  | r5 | 7.21M | 68 | 15 fixed. The other 53 are 3 parked classes. |

- Still open, parked in fuzz/known/snapshot (7 repros, not replayed). None has a security impact; all are cosmetic replay differences.
  - 2d2555fb, 43807485 (r5: 9 more): a tab-marked last cell on a wrapped row, on a 1-row screen. The row has scrolled into history before its mark can be put back.
  - 817c8380, c6254ef3, 5a1f04fe: the cursor (or saved cursor) is pending on a wrapped row, and every row it could step from either wraps or ends in a tab mark. One variant: a wide char in a 2-column row.
  - 049d87b9, 121b1d57 (r5: 42 more): regional-indicator clusters with more than one joined indicator, left by DECAWM off. No write sequence makes them.

## 2. SECURITY.md open items (all marked fixed there, each with a regression test)
- **`lb attach`:** new lb-cli/src/attach/filter.rs, a streaming allowlist filter whose output is the same for any chunking. It also filters the initial snapshot. On detach it resets modes and colours. `--raw` turns it off. There are 7 tests; the main one runs 45 hostile sequences, each split at every byte.
- **Clipboard policy:** `clipboard_sync = off|receive|both` per server in servers.json (lb_remote `ClipboardSync`, default receive). It is set with `lb connect --clipboard-sync`. The GUI sends copies only to `both` servers and ignores `off` servers. The local server counts as `both`. Tests are in lb-gui (`net::clip`), lb-cli (`connect`) and lb-remote (`registry`).
- **`cmdline_of`:** on macOS it now uses `lb_term::process::parse_procargs2`. The parser takes at most argc strings and stops at the trailing `NAME=value` run; a truncated buffer drops its tail. The buffer is sized by the kernel. Linux keeps /proc cmdline. Test: `procargs2_never_reads_the_environment`.
- **bash -i:** `bash_is_interactive` follows bash's own rule. Test: `bash_scripts_are_not_made_interactive`.

## 3. Dependencies
- cargo audit: RUSTSEC-2026-0459 (bundled SQLite, from history's rusqlite 0.38) is fixed by moving to rusqlite 0.41. 0 vulnerabilities are left. The 4 warnings are unmaintained crates: ttf-parser, plus zvariant/zbus_names, which are Linux-only through AccessKit.
- cargo deny: notify is CC0-1.0, so CC0-1.0 is added to the allowlist. After that, every section is ok.
- tungstenite: unified on 0.29, and Cargo.lock now has one tungstenite and one tokio-tungstenite.

## Not visually verified
- `lb attach` was not run against a real outer terminal (that would need a screen). The filter is unit-tested only.
- The GUI clipboard path is unit-tested (`send_targets`) and compiles, but no copy was made in the GUI.
