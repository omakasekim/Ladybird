# Terminal conformance

How closely `lb_term` (the pane emulator: alacritty_terminal 0.26 plus the forked vte parser
in `crates/lb-term/src/vt/`) follows xterm and the DEC VT standards. The evidence is a suite of
828 headless cases in `tests/conformance/` (crate `lb_conformance`).

```sh
nice -n 15 cargo test -p lb_conformance                 # run everything, print the scoreboard
nice -n 15 cargo test -p lb_conformance -- Margins tab  # filter by area or name substring
nice -n 15 cargo test -p lb_conformance -- --list
LB_CONFORMANCE_WRITE=1 nice -n 15 cargo test -p lb_conformance   # regenerate the table below
```

Nothing is drawn and no window opens. Each case drives a `Terminal` through `Vt`
(`tests/conformance/src/vt.rs`). `Vt` feeds bytes and collects the replies a program would
read, such as CPR, DA, DECRQM and DECRQSS. Assertions compare grid contents, attributes,
colours and cursor state, never pixels. `cursor()` reads the grid, and `assert_cursor` also
checks it through a CPR round trip. The `Pty` area uses a real kernel PTY (`openpty`, raw
mode). A thread plays the terminal on the master and answers on it, and the case reads
replies from the slave, like a program would.

## How cases are scored

Each case declares what it expects. The run fails if any case does something else, including
a known failure that starts passing (it must then be promoted).

- **Pass**: matches xterm, or the DEC standard where xterm follows it.
- **Policy**: a deliberate difference from xterm. Usually a security rule (SECURITY.md) or the
  fact that a pane is not a window. The case asserts lb_term's behaviour.
- **Not supported**: the feature is absent. The case asserts the fallback, so the sequence is
  consumed harmlessly and the next text lands where it should.
- **Known failure**: a real difference left as is. The case asserts the xterm behaviour and must
  fail, so a fix shows up.

## esctest and vttest

[esctest](https://gitlab.freedesktop.org/terminal-wg/esctest) (George Nachman, Thomas Dickey)
is GPL-2.0, so none of its code is vendored. It was cloned into `.scratch/` and used only as a
reference. The cases here are independent Rust tests that keep esctest's case names where they
correspond (`cup_zero_is_one`, `decstbm_cursor_moves_home`, ...). The `Vttest` area
re-creates vttest screens (menus 1, 2, 3, 8 and 11) from their documented pictures, not from its
code.

## Where lb_term follows xterm rather than alacritty

These are fixed in `crates/lb-term/src/xterm.rs`, hooked into the `Counting` handler, plus a few
dispatch additions in the vte fork. Each one has cases in the suite.

| Area | alacritty 0.26 | Now (xterm) |
|---|---|---|
| CUU/CUD/CNL/CPL | ignored the scroll margins; in DECOM, CUU moved *down* (origin re-applied) | stop at the margins when inside them, else at the screen edge |
| CHA/HPA in DECOM | also moved the cursor to the region's top row | column only |
| CPR in DECOM | absolute row | relative to the top margin |
| DECSC/DECRC | did not save DECOM or the GL shift (SO/SI/LS2/LS3) | both saved per screen |
| DECRESET 6 | flag only | homes the cursor |
| DECRESET 7 | kept a pending wrap | clears it |
| LNM (mode 20) | LF/VT/FF never did CR | LF/VT/FF do CR+LF when set (fork) |
| SGR 21 | "not bold" | double underline |
| DECSTR `CSI ! p` | ignored | soft reset (fork) |
| SS2/SS3, LS2/LS3 (`ESC N/O/n/o`) | ignored | implemented (fork) |
| DECCOLM `CSI ? 3 h/l` | cleared the screen and margins | ignored (xterm's default `c132` off); DECRQM ?3 = 4 |
| 47 / 1047 / 1048 | treated as unknown | implemented; the cursor is shared between screens as in xterm |
| HT with a pending wrap | line break | stays in the last column, wrap still pending |
| CBT | stayed put with no stop to the left; kept a pending wrap | column 1; clears the wrap |
| DECST8C `CSI ? 5 W` | no-op | stops every 8 columns |
| ED 1 | skipped row 1 with the cursor on row 2; rows above lost the BCE colour | fixed |
| EL 0 with a pending wrap | did nothing | erases the last column |
| DCH past the end of the line | wiped text *left* of the cursor | clamped to the cells on the right |
| IL / DL | column unchanged | cursor to the left margin |
| DECALN | margins and cursor kept | margins reset, cursor home |
| Editing half of a wide char (ICH/DCH/ECH/EL/ED/IRM print) | left an orphan half or a spacer | the whole glyph is blanked first |
| RIS | kept OSC 4/10/11/12 colours and modifyOtherKeys | resets them |
| `CSI = flags ; mode u` (kitty) | changed the active flags, not the stack entry, so `CSI ? u` and later pops were wrong | changes the top entry |
| `CSI > u` at stack depth 4096 | **panicked** (`title_stack.remove(0)` on the wrong stack): any program could crash the pane | bounded, no panic |
| `CSI 16 t` | no reply | `CSI 6 ; h ; w t` (cell size) |
| `CSI 22;1 t` / `23;1 t` | pushed/popped the window title | no-op (there is no icon title) |
| XTVERSION, DECRQSS, DECXCPR, DEC DSRs | no reply | fixed replies (SECURITY.md "Terminal replies") |
| SGR-pixels mouse 1016 | unknown | mode tracked, `input::encode_mouse_px` encodes it |
| BDSM `CSI 8 h/l`, SCP `CSI Ps SP k`, DECSET 2500/2501 (bidi) | unknown / ignored | tracked with DECRQM, reset by RIS, kept in snapshots; display reordering per docs/bidi.md (xterm has none: Policy cases) |

The differential fuzz tests (`fast_tests.rs` and `fuzz/` target `term_feed`) compare the fork
against upstream vte driving the same handler. Inputs that use one of the fork-only dispatch
changes (LNM, DECSTR, SS2/SS3/LS2/LS3, `CSI 16 t`, `CSI 22/23;1 t`) are detected by
`lb_term::fork_semantics` and only checked for panics. At least 80% of the cases must still be
compared.

## Policy decisions

- C1 controls encoded in UTF-8 (U+0080..U+009F) are ignored, not executed. This prevents
  U+009B CSI smuggling.
- A bracketed paste has any end marker inside it removed (SECURITY.md).
- Title and icon reports (`CSI 20/21 t`), window position, state and size changes, and the
  other XTWINOPS that would act on a window are ignored. A pane is not a window.
- ED 2 on the primary screen pushes the screen into scrollback (alacritty; deliberate in
  `counting.rs`). xterm only erases.
- Synchronized output (2026) is bounded. An update that never ends is applied once it reaches
  alacritty's buffer cap.
- 1007 (alternate scroll) and 1042 start in alacritty's defaults.

## Not supported

- DECSLRM / DECLRMM (left/right margins). `CSI ? 69 h` does nothing, `CSI Pl;Pr s` stays SCOSC
  and DECRQM ?69 answers 0.
- Blink (SGR 5/6), overline (53/55), fonts (10-20), ideograms (60-65). The attributes are
  consumed.
- ISO protected areas (SPA/EPA), DECSCA protection, the rectangle operations (DECERA, DECFRA,
  DECCRA, DECSERA), DECIC/DECDC, DECBI/DECFI.
- Mouse encodings 1005 (UTF-8) and 1015 (urxvt), grapheme cluster mode 2027, XTSAVE/XTRESTORE.
- National replacement character sets beyond UK/ASCII/DEC special graphics.

## Open items

- `lb-gui` `app/mouse.rs` still calls `encode_mouse`. To honour mode 1016 it has to call
  `lb_term::input::encode_mouse_px` with the pointer's pixel position in the pane.
- `crates/lb-web/src/emu.rs` mirrors lb_term's grid semantics. Its oracle passes, but the fixes
  above (tabs, ED/EL/DCH, wide-char splitting, DECALN, IL/DL) should be ported there.

<!-- scoreboard:start (generated by `LB_CONFORMANCE_WRITE=1 cargo test -p lb_conformance`) -->

| Area | Passed | Passed (policy) | Failed | Not supported | Cases |
|---|---:|---:|---:|---:|---:|
| Cursor movement | 86 | 1 | 0 | 1 | 88 |
| Margins and scrolling (DECSTBM, DECOM, DECSLRM) | 55 | 0 | 0 | 6 | 61 |
| Erase / insert / delete | 107 | 1 | 3 | 11 | 122 |
| Tabs | 43 | 0 | 2 | 0 | 45 |
| Character sets | 32 | 0 | 0 | 7 | 39 |
| SGR (incl. underline styles, 58/59) | 35 | 0 | 0 | 3 | 38 |
| DECSET / SM modes | 47 | 3 | 1 | 3 | 54 |
| DECRQM | 33 | 4 | 0 | 31 | 68 |
| Device reports (DA, DSR, CPR, XTVERSION, DECRQSS) | 50 | 1 | 1 | 3 | 55 |
| OSC colour queries and sets | 49 | 3 | 4 | 8 | 64 |
| XTWINOPS policy | 21 | 17 | 3 | 3 | 44 |
| Paste, focus, mouse encodings | 20 | 1 | 0 | 2 | 23 |
| Kitty keyboard flags | 18 | 0 | 0 | 0 | 18 |
| Synchronized output (2026) | 9 | 1 | 0 | 0 | 10 |
| Character width and graphemes | 30 | 0 | 0 | 1 | 31 |
| RIS / DECSTR | 46 | 0 | 1 | 2 | 49 |
| vttest-style screens | 16 | 0 | 0 | 0 | 16 |
| Real PTY round trips | 11 | 1 | 0 | 0 | 12 |
| **Total** | **708** | **33** | **15** | **81** | **837** |

**Known failures**

- Erase / insert / delete `ed_respects_iso_protection`: ISO protected areas (SPA/EPA, ESC V / ESC W) are not implemented: ED erases protected cells
- Erase / insert / delete `el_respects_iso_protection`: ISO protected areas (SPA/EPA, ESC V / ESC W) are not implemented: EL erases protected cells
- Erase / insert / delete `ech_respects_iso_protection`: ISO protected areas (SPA/EPA, ESC V / ESC W) are not implemented: ECH erases protected cells
- Tabs `resize_wider_after_tbc_3_has_no_new_stops`: alacritty TabStops::resize gives every new column the default every-8 stops, even after TBC 3; xterm keeps one fixed tab-stop table, so cleared stops stay cleared
- Tabs `resize_narrow_then_wide_keeps_custom_stop`: alacritty TabStops::resize truncates the table when narrowing and refills it with defaults when widening, so a custom stop beyond the narrow width is lost; xterm keeps it
- DECSET / SM modes `decset_altbuf`: 47 switches screens but re-entering finds the alternate screen blank: alacritty_terminal Term::swap_alt always runs inactive_grid.reset_region(..) on entry (used by xterm::alt_screen_no_save); xterm 47 keeps the alternate buffer's contents
- Device reports (DA, DSR, CPR, XTVERSION, DECRQSS) `decdsr_deccksr`: DECCKSR answers with Pid 1 whatever was asked: the ('n', [b'?']) arm in crates/lb-term/src/vt/ansi.rs passes only the first parameter to dec_device_status, and xterm.rs hard-codes DCS 1 ! ~ 0000 ST; xterm echoes the request id
- OSC colour queries and sets `change_color_rgbi`: rgbi: specs are not parsed (xparse_color in vt/ansi.rs knows only rgb: and #)
- OSC colour queries and sets `change_color_hash_bad_length_rejected`: #-specs whose length is not a multiple of 3, or with over 4 digits a channel, are accepted (parse_legacy_color in vt/ansi.rs does not check the length); XParseColor rejects them
- OSC colour queries and sets `change_color_many_pairs_in_one_osc`: an OSC 4 with 8 or more index;spec pairs is dropped whole: the parser keeps only MAX_OSC_PARAMS = 16 params (vt/parser.rs), and osc_dispatch's '4' arm in vt/ansi.rs then sees an even count and ignores everything
- OSC colour queries and sets `change_dynamic_color_rgbi`: rgbi: specs are not parsed (xparse_color in vt/ansi.rs knows only rgb: and #)
- XTWINOPS policy `xterm_winops_push_icon_and_window_pop_icon`: CSI 22;0 t pushes window and icon titles as one entry on Term's single title stack: 23;1 t (icon only) is now a no-op, but the following 23;2 t then has no separate window entry to pop
- XTWINOPS policy `xterm_save_save_set_state`: XTSAVE/XTRESTORE (CSI ? Pm s / CSI ? Pm r) are not implemented: csi_dispatch in vt/ansi.rs has no ('s', [b'?']) / ('r', [b'?']) arms
- XTWINOPS policy `xterm_save_save_reset_state`: XTSAVE/XTRESTORE are not implemented (no ('s'|'r', [b'?']) arm in vt/ansi.rs csi_dispatch)
- RIS / DECSTR `ris_exit_alt_screen_keeps_alt_contents`: the alternate buffer is blank after RIS + DECSET 47: alacritty_terminal Term::reset_state resets inactive_grid and Term::swap_alt clears the alternate grid on every entry; xterm keeps its contents

**Not supported (the fallback is tested)**

- Cursor movement `bs_reverse_wrap_not_supported`: reverse wraparound (DECSET 45) is not implemented: BS stops at column 1
- Margins and scrolling (DECSTBM, DECOM, DECSLRM) `declrmm_decrqm_not_recognized`: left/right margins (DECLRMM, mode 69) are not implemented: DECRQM ?69 answers 0 (not recognized)
- Margins and scrolling (DECSTBM, DECOM, DECSLRM) `declrmm_set_has_no_effect`: left/right margins (DECLRMM, mode 69) are not implemented: CSI ? 69 h is ignored
- Margins and scrolling (DECSTBM, DECOM, DECSLRM) `decslrm_acts_as_scosc`: DECSLRM is not implemented: with DECLRMM off, CSI Pl ; Pr s is SCOSC as in xterm
- Margins and scrolling (DECSTBM, DECOM, DECSLRM) `decslrm_after_declrmm_is_still_scosc`: DECSLRM is not implemented: even after CSI ? 69 h, CSI Pl ; Pr s saves the cursor and sets no margins
- Margins and scrolling (DECSTBM, DECOM, DECSLRM) `decslrm_does_not_limit_editing`: left/right margins are not implemented: after CSI ? 69 h and CSI 2;4 s, DCH/ICH/IL/DL/SU still act on full lines
- Margins and scrolling (DECSTBM, DECOM, DECSLRM) `decslrm_does_not_limit_wrapping`: left/right margins are not implemented: text written after CSI ? 69 h and CSI 5;10 s wraps at the screen edge
- Erase / insert / delete `decsca_is_ignored`: DECSCA (character protection) is not implemented: CSI 1 " q is ignored and later erases clear everything
- Erase / insert / delete `decsed_is_noop`: DECSED (selective erase in display) is not implemented: CSI ? Ps J is ignored
- Erase / insert / delete `decsel_is_noop`: DECSEL (selective erase in line) is not implemented: CSI ? Ps K is ignored
- Erase / insert / delete `decsera_is_noop`: DECSERA (selective erase rectangular area) is not implemented: CSI ... $ { is ignored
- Erase / insert / delete `decera_is_noop`: DECERA (erase rectangular area) is not implemented: CSI ... $ z is ignored
- Erase / insert / delete `decfra_is_noop`: DECFRA (fill rectangular area) is not implemented: CSI ... $ x is ignored
- Erase / insert / delete `deccra_is_noop`: DECCRA (copy rectangular area) is not implemented: CSI ... $ v is ignored
- Erase / insert / delete `decic_is_noop`: DECIC (insert column) is not implemented: CSI Pn ' } is ignored
- Erase / insert / delete `decdc_is_noop`: DECDC (delete column) is not implemented: CSI Pn ' ~ is ignored
- Erase / insert / delete `decbi_is_noop`: DECBI (back index) is not implemented: ESC 6 is ignored
- Erase / insert / delete `decfi_is_noop`: DECFI (forward index) is not implemented: ESC 9 is ignored
- Character sets `scs_gr_shifts_leave_gl_alone`: GR shifts LS1R/LS2R/LS3R (ESC ~ } |) mean nothing for UTF-8 input: ignored, GL is unaffected
- Character sets `scs_uk_nrcs`: the UK national set (ESC ( A, '#' -> '£') is not implemented: the designation is ignored
- Character sets `scs_national_sets_fall_back_to_ascii`: national replacement sets (Dutch, Finnish, French, French Canadian, German, Italian, Norwegian/Danish, Portuguese, Spanish, Swedish, Swiss) are not implemented: designations are ignored
- Character sets `scs_national_sets_with_decnrcm`: national replacement sets are not implemented even with DECNRCM (CSI ? 42 h)
- Character sets `scs_supplemental_sets_fall_back_to_ascii`: DEC supplemental, technical and ISO Latin-1 supplemental sets (ESC ( <, ESC ( >, ESC ( % 5, ESC - A) are not implemented
- Character sets `scs_96_char_sets_ignored`: 96-character sets (ESC - . /) are not implemented: designations are ignored
- Character sets `scs_alternate_rom_ignored`: the VT100 alternate ROM sets (ESC ( 1 / ESC ( 2) are not implemented
- SGR (incl. underline styles, 58/59) `sgr_blink_ignored`: blink (SGR 5/6) is accepted and not drawn; no cell flag
- SGR (incl. underline styles, 58/59) `sgr_overline_ignored`: overline (SGR 53/55) has no cell flag: accepted and ignored
- SGR (incl. underline styles, 58/59) `sgr_fonts_and_ideograms_ignored`: fonts (SGR 10-20) and ideograms (60-65) are ignored
- DECSET / SM modes `decset_deccolm_keeps_width`: 132-column mode is not offered: DECSET 3 keeps the width at 80 (a pane's size belongs to the client window); xterm resizes when allowColumnMode is on
- DECSET / SM modes `decset_decscnm_is_ignored`: reverse video (DECSCNM) is not implemented: DECSET 5 changes no cell and no colour
- DECSET / SM modes `decset_more_fix_not_supported`: xterm's curses "more" fix (DECSET 41) is not implemented: a TAB after a full line does the same with 41 set or reset
- DECRQM `decrqm_ansi_kam`: KAM (keyboard lock) is not implemented on purpose: a program must not lock the user's keyboard; DECRQM says 0
- DECRQM `decrqm_ansi_srm`: SRM (local echo) is not implemented; DECRQM says 0
- DECRQM `decrqm_ansi_gatm`: GATM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)
- DECRQM `decrqm_ansi_srtm`: SRTM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)
- DECRQM `decrqm_ansi_vem`: VEM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)
- DECRQM `decrqm_ansi_hem`: HEM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)
- DECRQM `decrqm_ansi_pum`: PUM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)
- DECRQM `decrqm_ansi_feam`: FEAM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)
- DECRQM `decrqm_ansi_fetm`: FETM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)
- DECRQM `decrqm_ansi_matm`: MATM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)
- DECRQM `decrqm_ansi_ttm`: TTM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)
- DECRQM `decrqm_ansi_satm`: SATM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)
- DECRQM `decrqm_ansi_tsm`: TSM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)
- DECRQM `decrqm_ansi_ebm`: EBM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)
- DECRQM `decrqm_dec_deccolm`: 132-column mode is not offered (the pane size belongs to the window): DECRQM ?3 says 4, permanently reset (0 would also do)
- DECRQM `decrqm_dec_decsclm`: smooth scroll (DECSCLM) is not implemented; DECRQM says 0
- DECRQM `decrqm_dec_decscnm`: reverse video (DECSCNM) is not implemented; DECRQM says 0
- DECRQM `decrqm_dec_decarm`: auto-repeat (DECARM) belongs to the client's keyboard; DECRQM says 0 (xterm says 4)
- DECRQM `decrqm_dec_x10_mouse`: X10 mouse (?9) is not implemented; DECRQM says 0
- DECRQM `decrqm_dec_decpff`: printing (DECPFF) is not implemented; DECRQM says 0
- DECRQM `decrqm_dec_decpex`: printing (DECPEX) is not implemented; DECRQM says 0
- DECRQM `decrqm_dec_decnrcm`: national replacement charsets (DECNRCM) are not implemented; DECRQM says 0
- DECRQM `decrqm_dec_reverse_wraparound`: reverse wraparound (?45) is not implemented; DECRQM says 0
- DECRQM `decrqm_dec_dechccm`: horizontal cursor coupling (DECHCCM) is not recognized: DECRQM says 0, xterm says 4
- DECRQM `decrqm_dec_decnkm`: DECNKM (?66) is not implemented (DECKPAM / DECKPNM are); DECRQM says 0
- DECRQM `decrqm_dec_decbkm`: DECBKM (?67, backspace sends BS) is not implemented; DECRQM says 0
- DECRQM `decrqm_dec_declrmm`: left/right margins (DECLRMM ?69) are not implemented; DECRQM says 0
- DECRQM `decrqm_dec_decncsm`: DECNCSM (?95) is meaningless without 132-column mode; DECRQM says 0
- DECRQM `decrqm_dec_mouse_1001`: highlight mouse tracking (?1001) is not implemented (it needs a host reply protocol); DECRQM says 0
- DECRQM `decrqm_dec_urxvt_mouse_1015`: urxvt mouse encoding (?1015) is not implemented; DECRQM says 0
- DECRQM `decrqm_dec_grapheme_2027`: grapheme cluster mode (?2027) is not reported, although clustering is always on; DECRQM says 0 (3, permanently set, would also be right)
- Device reports (DA, DSR, CPR, XTVERSION, DECRQSS) `da3_not_answered`: DA3 (`CSI = c`, DECRPTUI unit id) is not answered: there is no unit id to report
- Device reports (DA, DSR, CPR, XTVERSION, DECRQSS) `decid_8bit_reply_stays_7bit`: 8-bit controls (S8C1T) are not implemented: replies stay 7-bit
- Device reports (DA, DSR, CPR, XTVERSION, DECRQSS) `decrqss_decslrm_invalid`: DECSLRM is not supported: DECRQSS for it is answered as invalid
- OSC colour queries and sets `change_color_cie_specs_ignored`: device-independent X colour specs (CIEXYZ, CIEuvY, CIExyY, CIELab, CIELuv, TekHVC) are ignored
- OSC colour queries and sets `change_color_named_spec_ignored`: X11 colour names (red, SlateBlue, ...) need the X colour database; the spec is ignored
- OSC colour queries and sets `change_dynamic_color_cie_specs_ignored`: device-independent X colour specs are ignored
- OSC colour queries and sets `change_dynamic_color_chain_stops_after_12`: dynamic colours past the cursor (13 pointer fg, 14 pointer bg, 15-16 Tektronix, 17 highlight bg, 19 highlight fg) are not modelled: a chain stops after 12
- OSC colour queries and sets `change_dynamic_color_osc13_to_19_ignored`: OSC 13..19 (pointer, Tektronix and highlight colours) are not modelled: no reply
- OSC colour queries and sets `change_special_color_set_ignored`: OSC 5 special colours (bold, underline, blink, reverse, italic) are not modelled: sets are ignored
- OSC colour queries and sets `change_special_color_query_no_reply`: OSC 5 special colours are not modelled: queries get no reply
- OSC colour queries and sets `reset_special_color_is_noop`: OSC 105 (reset special colours) is a no-op: there are no special colours
- XTWINOPS policy `osc_icon_title_does_not_set_window_title`: icon names (OSC 1) are not tracked: ignored, the window title is unchanged
- XTWINOPS policy `sm_title_set_hex_query_utf8`: hex-encoded titles (CSI > 0 t / > 1 t) are not supported: titles are always taken as UTF-8 text
- XTWINOPS policy `sm_title_set_hex_query_hex`: hex-encoded titles are not supported; the hex query mode has nothing to report
- Paste, focus, mouse encodings `mouse_utf8_1005_not_encoded`: UTF-8 mouse coordinates (1005) are not encoded: events use X10 bytes, dropped past column 223
- Paste, focus, mouse encodings `mouse_urxvt_1015_not_supported`: urxvt mouse encoding (1015) is not recognized
- Character width and graphemes `width_mode_2027_not_recognized`: mode 2027 (grapheme cluster mode) is not recognized: emoji clusters are always on, other scripts use per-code-point widths
- RIS / DECSTR `ris_reset_deccolm`: 132-column mode is not implemented: after DECSET 3 and RIS the width is still 80
- RIS / DECSTR `decstr_reverse_wraparound`: reverse wraparound (?45) is not implemented, so BS stays in column 1 with or without DECSTR

**Deliberate differences from xterm (policy)**

- Cursor movement `c1_controls_in_utf8_are_ignored`: C1 controls encoded as UTF-8 (U+0080..U+009F) are ignored, not executed: U+009B would otherwise be a CSI that filters stripping ESC miss
- Erase / insert / delete `ed_2_saves_screen_to_scrollback`: ED 2 on the primary screen pushes the erased screen into scrollback (as VTE and kitty do) so output cleared by `clear` stays reachable; xterm only erases
- DECSET / SM modes `bidi_bdsm_reset_is_explicit_mode`: Terminal WG BiDi recommendation; xterm has no bidi modes
- DECSET / SM modes `bidi_scp_keeps_the_grid_logical`: Terminal WG BiDi recommendation; xterm has no bidi modes
- DECSET / SM modes `bidi_ris_resets_bidi_modes`: Terminal WG BiDi recommendation; xterm has no bidi modes
- DECRQM `decrqm_initial_alternate_scroll_on`: alternate scroll (?1007) starts on (alacritty_terminal TermMode::default) so the wheel scrolls full-screen programs that do not ask for the mouse; xterm starts with it off
- DECRQM `decrqm_initial_urgency_on`: urgency on BEL (?1042) starts on (alacritty_terminal TermMode::default) so a bell marks the pane; xterm starts with it off
- DECRQM `bidi_bdsm_defaults_to_implicit`: Terminal WG BiDi recommendation; xterm has no bidi modes
- DECRQM `bidi_decset_2500_2501_report`: Terminal WG BiDi recommendation; xterm has no bidi modes
- Device reports (DA, DSR, CPR, XTVERSION, DECRQSS) `reports_mirror_terminal_never_replies`: GUI mirror terminals (set_replies(false)) never answer, so only the server's terminal types replies into the pane (docs/SECURITY.md)
- OSC colour queries and sets `change_color_special_indices_ignored`: OSC 4 indices 256..260 (xterm's special colours bold/underline/blink/reverse/italic) are not modelled: no reply, no change
- OSC colour queries and sets `change_color_mirror_never_replies`: GUI mirror terminals (set_replies(false)) never answer, but still apply colour sets
- OSC colour queries and sets `change_dynamic_color_mirror_never_replies`: GUI mirror terminals never answer OSC 10/11/12 queries
- XTWINOPS policy `xterm_winops_report_window_state`: CSI 11 t (iconified?) gets no reply: a pane is not a window
- XTWINOPS policy `xterm_winops_report_window_position`: CSI 13 t / 13;2 t (window position) get no reply: a pane must not learn where the window is
- XTWINOPS policy `xterm_winops_report_screen_size_pixels`: CSI 15 t (screen size in pixels) gets no reply
- XTWINOPS policy `xterm_winops_report_screen_size_chars`: CSI 19 t (screen size in chars) gets no reply
- XTWINOPS policy `xterm_winops_report_icon_label`: CSI 20 t (icon label report) is never answered: a report would type program-chosen text into the pane
- XTWINOPS policy `xterm_winops_report_window_label`: CSI 21 t (title report) is never answered: a report would type program-chosen text into the pane
- XTWINOPS policy `xterm_winops_report_hostile_title_not_answered`: title reports stay off even for a hostile title
- XTWINOPS policy `xterm_winops_mirror_never_replies`: GUI mirror terminals never answer CSI 14/18 t
- XTWINOPS policy `xterm_winops_iconify_deiconify`: CSI 1/2 t (de-/iconify) are ignored: a pane cannot iconify the window
- XTWINOPS policy `xterm_winops_move_to_xy`: CSI 3;x;y t (move window) is ignored
- XTWINOPS policy `xterm_winops_resize_pixels`: CSI 4;h;w t (resize in pixels) is ignored: a pane cannot resize the window
- XTWINOPS policy `xterm_winops_resize_chars`: CSI 8;h;w t (resize in chars) is ignored: a pane cannot resize the window
- XTWINOPS policy `xterm_winops_raise_lower_refresh`: CSI 5/6/7 t (raise, lower, refresh) are ignored
- XTWINOPS policy `xterm_winops_maximize`: CSI 9;Ps t (maximize) is ignored
- XTWINOPS policy `xterm_winops_fullscreen`: CSI 10;Ps t (full screen) is ignored
- XTWINOPS policy `xterm_winops_decslpp`: CSI Ps t with Ps >= 24 (DECSLPP, set lines per page) is ignored
- XTWINOPS policy `sm_title_set_utf8_query_hex`: query modes (CSI > 2 t / > 3 t) only change title reports, which are never answered
- Paste, focus, mouse encodings `paste_bracketed_strips_end_marker`: an end marker inside a bracketed paste is removed (xterm passes it through, letting pasted text escape the bracket)
- Synchronized output (2026) `sync_large_update_is_bounded`: the buffer is bounded: an update that never ends is applied once it reaches alacritty's cap instead of growing memory
- Real PTY round trips `pty_title_report_silent`: title report (CSI 21 t) is never answered

<!-- scoreboard:end -->
