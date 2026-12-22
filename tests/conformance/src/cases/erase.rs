//! Erase / insert / delete: ED, EL, ECH, ICH, DCH, IL, DL, REP, DECALN, IRM (esctest ed, el,
//! ech, ich, dch, il, dl, rep, decaln, sm/rm IRM), plus background colour erase (BCE), ED 3
//! and wide characters split by ICH/DCH/ECH.
//!
//! esctest variants that need left/right margins (DECSLRM) are reduced here to their
//! top/bottom-margin part; DECLRMM itself is covered as "not supported" in `margins.rs`. The DEC
//! rectangle and selective-erase operations are not implemented: each has one case checking
//! that its sequence is a harmless no-op.

use crate::case;
use crate::esc::*;
use crate::suite::{Case, Expect::*};
use crate::vt::Vt;
use lb_term::{CellFlags, Color};

const RED: Color = Color::Indexed(1);
const BLUE: Color = Color::Indexed(4);

pub fn cases() -> Vec<Case> {
    vec![
        // ED
        case!(EraseInsert, Pass, ed_default),
        case!(EraseInsert, Pass, ed_0),
        case!(EraseInsert, Pass, ed_1),
        case!(EraseInsert, Pass, ed_2),
        case!(EraseInsert, Pass, ed_3_keeps_screen),
        case!(EraseInsert, Pass, ed_3_clears_scrollback),
        case!(EraseInsert, Pass, ed_0_with_scroll_region),
        case!(EraseInsert, Pass, ed_1_with_scroll_region),
        case!(EraseInsert, Pass, ed_1_on_second_row_clears_first_row),
        case!(EraseInsert, Pass, ed_2_with_scroll_region),
        case!(EraseInsert, Pass, ed_2_in_origin_mode_clears_whole_screen),
        case!(EraseInsert, Pass, ed_does_not_move_cursor),
        case!(EraseInsert, Pass, ed_0_at_last_column_with_pending_wrap),
        case!(EraseInsert, Pass, ed_unknown_param_is_ignored),
        case!(
            EraseInsert,
            Policy(
                "ED 2 on the primary screen pushes the erased screen into scrollback (as VTE and kitty do) so output cleared by `clear` stays reachable; xterm only erases"
            ),
            ed_2_saves_screen_to_scrollback
        ),
        case!(
            EraseInsert,
            KnownFail(
                "ISO protected areas (SPA/EPA, ESC V / ESC W) are not implemented: ED erases protected cells"
            ),
            ed_respects_iso_protection
        ),
        // EL
        case!(EraseInsert, Pass, el_default),
        case!(EraseInsert, Pass, el_0),
        case!(EraseInsert, Pass, el_1),
        case!(EraseInsert, Pass, el_2),
        case!(EraseInsert, Pass, el_ignores_scroll_region),
        case!(EraseInsert, Pass, el_does_not_move_cursor),
        case!(EraseInsert, Pass, el_only_touches_cursor_line),
        case!(EraseInsert, Pass, el_0_at_last_column_with_pending_wrap),
        case!(EraseInsert, Pass, el_1_at_last_column_clears_line),
        case!(EraseInsert, Pass, el_unknown_param_is_ignored),
        case!(
            EraseInsert,
            KnownFail(
                "ISO protected areas (SPA/EPA, ESC V / ESC W) are not implemented: EL erases protected cells"
            ),
            el_respects_iso_protection
        ),
        // ECH
        case!(EraseInsert, Pass, ech_default_param),
        case!(EraseInsert, Pass, ech_explicit_param),
        case!(EraseInsert, Pass, ech_zero_param_is_one),
        case!(EraseInsert, Pass, ech_ignores_scroll_region),
        case!(EraseInsert, Pass, ech_outside_scroll_region),
        case!(EraseInsert, Pass, ech_stops_at_right_edge),
        case!(EraseInsert, Pass, ech_does_not_move_cursor),
        case!(EraseInsert, Pass, ech_does_not_shift_text),
        case!(
            EraseInsert,
            KnownFail(
                "ISO protected areas (SPA/EPA, ESC V / ESC W) are not implemented: ECH erases protected cells"
            ),
            ech_respects_iso_protection
        ),
        // ICH
        case!(EraseInsert, Pass, ich_default_param),
        case!(EraseInsert, Pass, ich_explicit_param),
        case!(EraseInsert, Pass, ich_zero_param_is_one),
        case!(EraseInsert, Pass, ich_scroll_off_right_edge),
        case!(EraseInsert, Pass, ich_scroll_entirely_off_right_edge),
        case!(EraseInsert, Pass, ich_does_not_move_cursor),
        case!(EraseInsert, Pass, ich_works_outside_top_bottom_margins),
        case!(EraseInsert, Pass, ich_at_last_column),
        // DCH
        case!(EraseInsert, Pass, dch_default_param),
        case!(EraseInsert, Pass, dch_explicit_param),
        case!(EraseInsert, Pass, dch_zero_param_is_one),
        case!(EraseInsert, Pass, dch_works_outside_top_bottom_margin),
        case!(EraseInsert, Pass, dch_delete_more_than_remaining),
        case!(EraseInsert, Pass, dch_does_not_move_cursor),
        case!(EraseInsert, Pass, dch_at_last_column),
        case!(EraseInsert, Pass, dch_pulls_text_from_right_edge),
        // IL
        case!(EraseInsert, Pass, il_default_param),
        case!(EraseInsert, Pass, il_explicit_param),
        case!(EraseInsert, Pass, il_scrolls_off_bottom),
        case!(EraseInsert, Pass, il_respects_scroll_region),
        case!(EraseInsert, Pass, il_respects_scroll_region_over),
        case!(EraseInsert, Pass, il_above_scroll_region),
        case!(EraseInsert, Pass, il_below_scroll_region),
        case!(EraseInsert, Pass, il_at_bottom_margin),
        case!(EraseInsert, Pass, il_moves_cursor_to_left_margin),
        case!(EraseInsert, Pass, il_does_not_add_to_scrollback),
        // DL
        case!(EraseInsert, Pass, dl_default_param),
        case!(EraseInsert, Pass, dl_explicit_param),
        case!(EraseInsert, Pass, dl_delete_more_than_visible),
        case!(EraseInsert, Pass, dl_in_scroll_region),
        case!(EraseInsert, Pass, dl_in_scroll_region_over),
        case!(EraseInsert, Pass, dl_outside_scroll_region),
        case!(EraseInsert, Pass, dl_below_scroll_region),
        case!(EraseInsert, Pass, dl_moves_cursor_to_left_margin),
        case!(EraseInsert, Pass, dl_does_not_add_to_scrollback),
        // REP
        case!(EraseInsert, Pass, rep_default_param),
        case!(EraseInsert, Pass, rep_explicit_param),
        case!(EraseInsert, Pass, rep_zero_param_is_one),
        case!(EraseInsert, Pass, rep_respects_top_bottom_margins),
        case!(EraseInsert, Pass, rep_wraps_at_right_edge),
        case!(EraseInsert, Pass, rep_wide_char),
        case!(EraseInsert, Pass, rep_without_preceding_char_is_noop),
        case!(EraseInsert, Pass, rep_keeps_attributes),
        // DECALN
        case!(EraseInsert, Pass, decaln_fills_screen),
        case!(EraseInsert, Pass, decaln_moves_cursor_home),
        case!(EraseInsert, Pass, decaln_clears_margins),
        // IRM
        case!(EraseInsert, Pass, sm_irm),
        case!(
            EraseInsert,
            Pass,
            sm_irm_does_not_wrap_unless_cursor_at_margin
        ),
        case!(EraseInsert, Pass, rm_irm),
        case!(EraseInsert, Pass, irm_pushes_text_off_right_edge),
        case!(EraseInsert, Pass, irm_wide_char_inserts_two_cells),
        case!(EraseInsert, Pass, irm_decrqm),
        // BCE
        case!(EraseInsert, Pass, ed_respects_bce),
        case!(EraseInsert, Pass, el_respects_bce),
        case!(EraseInsert, Pass, ech_respects_bce),
        case!(EraseInsert, Pass, ich_respects_bce),
        case!(EraseInsert, Pass, dch_respects_bce),
        case!(EraseInsert, Pass, il_respects_bce),
        case!(EraseInsert, Pass, dl_respects_bce),
        case!(EraseInsert, Pass, su_respects_bce),
        case!(EraseInsert, Pass, sd_respects_bce),
        case!(EraseInsert, Pass, lf_scroll_respects_bce),
        case!(EraseInsert, Pass, bce_does_not_copy_other_attributes),
        case!(EraseInsert, Pass, bce_default_bg_after_sgr_reset),
        // Wide characters
        case!(EraseInsert, Pass, ech_on_left_half_of_wide_char),
        case!(EraseInsert, Pass, ech_on_right_half_of_wide_char),
        case!(EraseInsert, Pass, ech_ending_on_left_half_of_wide_char),
        case!(EraseInsert, Pass, ich_on_left_half_shifts_wide_char),
        case!(EraseInsert, Pass, ich_on_right_half_of_wide_char),
        case!(EraseInsert, Pass, ich_pushes_wide_char_off_right_edge),
        case!(EraseInsert, Pass, dch_on_left_half_of_wide_char),
        case!(EraseInsert, Pass, dch_on_right_half_of_wide_char),
        case!(EraseInsert, Pass, dch_splitting_wide_char_at_end_of_range),
        case!(EraseInsert, Pass, el_0_on_right_half_of_wide_char),
        case!(EraseInsert, Pass, el_1_on_left_half_of_wide_char),
        // DEC rectangle / selective operations: not implemented.
        case!(
            EraseInsert,
            Unsupported(
                "DECSCA (character protection) is not implemented: CSI 1 \" q is ignored and later erases clear everything"
            ),
            decsca_is_ignored
        ),
        case!(
            EraseInsert,
            Unsupported(
                "DECSED (selective erase in display) is not implemented: CSI ? Ps J is ignored"
            ),
            decsed_is_noop
        ),
        case!(
            EraseInsert,
            Unsupported(
                "DECSEL (selective erase in line) is not implemented: CSI ? Ps K is ignored"
            ),
            decsel_is_noop
        ),
        case!(
            EraseInsert,
            Unsupported(
                "DECSERA (selective erase rectangular area) is not implemented: CSI ... $ { is ignored"
            ),
            decsera_is_noop
        ),
        case!(
            EraseInsert,
            Unsupported(
                "DECERA (erase rectangular area) is not implemented: CSI ... $ z is ignored"
            ),
            decera_is_noop
        ),
        case!(
            EraseInsert,
            Unsupported(
                "DECFRA (fill rectangular area) is not implemented: CSI ... $ x is ignored"
            ),
            decfra_is_noop
        ),
        case!(
            EraseInsert,
            Unsupported(
                "DECCRA (copy rectangular area) is not implemented: CSI ... $ v is ignored"
            ),
            deccra_is_noop
        ),
        case!(
            EraseInsert,
            Unsupported("DECIC (insert column) is not implemented: CSI Pn ' } is ignored"),
            decic_is_noop
        ),
        case!(
            EraseInsert,
            Unsupported("DECDC (delete column) is not implemented: CSI Pn ' ~ is ignored"),
            decdc_is_noop
        ),
        case!(
            EraseInsert,
            Unsupported("DECBI (back index) is not implemented: ESC 6 is ignored"),
            decbi_is_noop
        ),
        case!(
            EraseInsert,
            Unsupported("DECFI (forward index) is not implemented: ESC 9 is ignored"),
            decfi_is_noop
        ),
    ]
}

// ---- helpers ----------------------------------------------------------------------------

/// `a` on row 1, `bcd` on row 3, `e` on row 5; cursor on the `c`.
fn prep_sparse(t: &mut Vt) {
    t.w(cup(1, 1))
        .w("a")
        .w(cup(1, 3))
        .w("bcd")
        .w(cup(1, 5))
        .w("e");
    t.w(cup(2, 3));
}

/// Rows 1-3 `abcde`, `fghij`, `klmno`.
fn prep_three(t: &mut Vt) {
    for (i, l) in ["abcde", "fghij", "klmno"].iter().enumerate() {
        t.w(cup(1, i as u32 + 1)).w(l);
    }
}

/// Rows 1-5 `abcde` .. `uvwxy`; cursor on the `h` (3, 2).
fn prep_five(t: &mut Vt) {
    for (i, l) in ["abcde", "fghij", "klmno", "pqrst", "uvwxy"]
        .iter()
        .enumerate()
    {
        t.w(cup(1, i as u32 + 1)).w(l);
    }
    t.w(cup(3, 2));
}

const FIVE: [&str; 5] = ["abcde", "fghij", "klmno", "pqrst", "uvwxy"];

/// Every row `y` holds `%04d` of `y`; cursor at (1, 2).
fn prep_numbered(t: &mut Vt) {
    for y in 1..=t.rows() {
        t.w(cup(1, y as u32)).w(format!("{y:04}"));
    }
    t.w(cup(1, 2));
}

fn numbered_col(t: &Vt) -> Vec<String> {
    (1..=t.rows())
        .map(|y| t.rect(1, y, 4, y).remove(0))
        .collect()
}

/// No half of a wide char is left without its other half on row `y`.
#[track_caller]
fn assert_no_split_wide(t: &Vt, y: usize) {
    for x in 1..=t.cols() {
        let f = t.flags(x, y);
        if f.contains(CellFlags::WIDE_CHAR) {
            assert!(
                x < t.cols() && t.flags(x + 1, y).contains(CellFlags::WIDE_CHAR_SPACER),
                "wide char at ({x},{y}) lost its right half\n{}",
                t.dump()
            );
        }
        if f.contains(CellFlags::WIDE_CHAR_SPACER) {
            assert!(
                x > 1 && t.flags(x - 1, y).contains(CellFlags::WIDE_CHAR),
                "orphan wide-char spacer at ({x},{y})\n{}",
                t.dump()
            );
        }
    }
}

/// Text of row `y` with wide spacers dropped and trailing blanks trimmed.
fn text(t: &Vt, y: usize) -> String {
    t.line(y).trim_end().to_owned()
}

/// Writes text, sends `seq`, and checks screen and cursor did not change.
#[track_caller]
fn assert_noop(seq: &str) {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(cup(2, 3));
    let before = t.screen();
    t.w(seq);
    assert_eq!(
        t.screen(),
        before,
        "screen changed by {seq:?}\n{}",
        t.dump()
    );
    t.assert_cursor(2, 3);
    // The parser is back in ground state: plain text prints where expected.
    t.w("Z");
    t.assert_rect(1, 3, 5, 3, &["kZmno"]);
}

// ---- ED ---------------------------------------------------------------------------------

fn ed_default() {
    let mut t = Vt::new();
    prep_sparse(&mut t);
    t.w("\x1b[J");
    t.assert_rect(1, 1, 3, 5, &["a  ", "   ", "b  ", "   ", "   "]);
}

fn ed_0() {
    let mut t = Vt::new();
    prep_sparse(&mut t);
    t.w(ed(0));
    t.assert_rect(1, 1, 3, 5, &["a  ", "   ", "b  ", "   ", "   "]);
}

fn ed_1() {
    let mut t = Vt::new();
    prep_sparse(&mut t);
    t.w(ed(1));
    t.assert_rect(1, 1, 3, 5, &["   ", "   ", "  d", "   ", "e  "]);
}

fn ed_2() {
    let mut t = Vt::new();
    prep_sparse(&mut t);
    t.w(ed(2));
    t.assert_rect(1, 1, 3, 5, &["   "; 5]);
}

fn ed_3_keeps_screen() {
    let mut t = Vt::new();
    prep_sparse(&mut t);
    t.w(ed(3));
    t.assert_rect(1, 1, 3, 5, &["a  ", "   ", "bcd", "   ", "e  "]);
    t.assert_cursor(2, 3);
}

fn ed_3_clears_scrollback() {
    let mut t = Vt::new();
    for i in 0..40 {
        t.w(format!("line{i}\r\n"));
    }
    assert!(t.t.history_size() > 0, "setup: lines scrolled into history");
    let before = t.screen();
    t.w(ed(3));
    assert_eq!(t.t.history_size(), 0, "ED 3 drops the scrollback");
    assert_eq!(t.screen(), before, "ED 3 leaves the screen alone");
}

fn ed_0_with_scroll_region() {
    let mut t = Vt::new();
    prep_three(&mut t);
    t.w(stbm(2, 3)).w(cup(3, 2)).w(ed(0)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 3, &["abcde", "fg   ", "     "]);
}

fn ed_1_with_scroll_region() {
    let mut t = Vt::new();
    prep_three(&mut t);
    t.w(stbm(2, 3)).w(cup(3, 2)).w(ed(1)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 3, &["     ", "   ij", "klmno"]);
}

fn ed_1_on_second_row_clears_first_row() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(cup(2, 2)).w(ed(1));
    t.assert_rect(1, 1, 5, 3, &["     ", "  hij", "klmno"]);
}

fn ed_2_with_scroll_region() {
    let mut t = Vt::new();
    prep_three(&mut t);
    t.w(stbm(2, 3)).w(cup(3, 2)).w(ed(2)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 3, &["     "; 3]);
}

fn ed_2_in_origin_mode_clears_whole_screen() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 3)).w(decset(DECOM)).w(ed(2));
    t.w(decreset(DECOM)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["     "; 5]);
}

fn ed_does_not_move_cursor() {
    for p in [0, 1, 2, 3] {
        let mut t = Vt::new();
        prep_sparse(&mut t);
        t.w(ed(p));
        assert_eq!(t.cursor(), (2, 3), "ED {p} moved the cursor\n{}", t.dump());
    }
}

/// With wrap pending the cursor is still on the last column, so ED 0 erases that cell.
fn ed_0_at_last_column_with_pending_wrap() {
    let mut t = Vt::new();
    t.w("x".repeat(80))
        .w(cup(1, 2))
        .w("yy")
        .w(cup(1, 1))
        .w("x".repeat(80));
    assert!(t.pending_wrap());
    t.w(ed(0));
    t.assert_rect(78, 1, 80, 1, &["xx "]);
    t.assert_rect(1, 2, 3, 2, &["   "]);
}

fn ed_unknown_param_is_ignored() {
    let mut t = Vt::new();
    prep_sparse(&mut t);
    t.w(ed(9));
    t.assert_rect(1, 1, 3, 5, &["a  ", "   ", "bcd", "   ", "e  "]);
}

fn ed_2_saves_screen_to_scrollback() {
    let mut t = Vt::new();
    t.w("one\r\ntwo\r\nthree");
    assert_eq!(t.t.history_size(), 0);
    t.w(ed(2));
    assert!(
        t.t.history_size() >= 3,
        "ED 2 pushes the screen into history"
    );
    t.assert_screen(&[]);
    assert_eq!(t.cursor(), (6, 3), "ED 2 does not move the cursor");
}

fn ed_respects_iso_protection() {
    let mut t = Vt::new();
    t.w("ab\x1bVc\x1bW").w(cup(1, 1)).w(ed(0));
    t.assert_rect(1, 1, 3, 1, &["  c"]);
}

// ---- EL ---------------------------------------------------------------------------------

fn prep_el(t: &mut Vt) {
    t.w(cup(1, 1)).w("abcdefghij").w(cup(5, 1));
}

fn el_default() {
    let mut t = Vt::new();
    prep_el(&mut t);
    t.w("\x1b[K");
    t.assert_rect(1, 1, 10, 1, &["abcd      "]);
}

fn el_0() {
    let mut t = Vt::new();
    prep_el(&mut t);
    t.w(el(0));
    t.assert_rect(1, 1, 10, 1, &["abcd      "]);
}

fn el_1() {
    let mut t = Vt::new();
    prep_el(&mut t);
    t.w(el(1));
    t.assert_rect(1, 1, 10, 1, &["     fghij"]);
}

fn el_2() {
    let mut t = Vt::new();
    prep_el(&mut t);
    t.w(el(2));
    t.assert_rect(1, 1, 10, 1, &["          "]);
}

fn el_ignores_scroll_region() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4))
        .w(cup(3, 1))
        .w(el(2))
        .w(cup(3, 5))
        .w(el(0))
        .w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["     ", "fghij", "klmno", "pqrst", "uv   "]);
}

fn el_does_not_move_cursor() {
    for p in [0, 1, 2] {
        let mut t = Vt::new();
        prep_el(&mut t);
        t.w(el(p));
        assert_eq!(t.cursor(), (5, 1), "EL {p} moved the cursor\n{}", t.dump());
    }
}

fn el_only_touches_cursor_line() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(el(2));
    t.assert_rect(1, 1, 5, 5, &["abcde", "     ", "klmno", "pqrst", "uvwxy"]);
}

fn el_0_at_last_column_with_pending_wrap() {
    let mut t = Vt::new();
    t.w("x".repeat(80));
    assert!(t.pending_wrap());
    t.w(el(0));
    t.assert_rect(78, 1, 80, 1, &["xx "]);
}

fn el_1_at_last_column_clears_line() {
    let mut t = Vt::new();
    t.w("x".repeat(80)).w(el(1));
    assert_eq!(text(&t, 1), "");
}

fn el_unknown_param_is_ignored() {
    let mut t = Vt::new();
    prep_el(&mut t);
    t.w(el(7));
    t.assert_rect(1, 1, 10, 1, &["abcdefghij"]);
}

fn el_respects_iso_protection() {
    let mut t = Vt::new();
    t.w("ab\x1bVc\x1bW").w(cup(1, 1)).w(el(2));
    t.assert_rect(1, 1, 3, 1, &["  c"]);
}

// ---- ECH --------------------------------------------------------------------------------

fn ech_default_param() {
    let mut t = Vt::new();
    t.w("abc").w(cup(1, 1)).w("\x1b[X");
    t.assert_rect(1, 1, 3, 1, &[" bc"]);
}

fn ech_explicit_param() {
    let mut t = Vt::new();
    t.w("abc").w(cup(1, 1)).w(ech(2));
    t.assert_rect(1, 1, 3, 1, &["  c"]);
}

fn ech_zero_param_is_one() {
    let mut t = Vt::new();
    t.w("abc").w(cup(1, 1)).w(ech(0));
    t.assert_rect(1, 1, 3, 1, &[" bc"]);
}

fn ech_ignores_scroll_region() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(cup(3, 3)).w(ech(2)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "fghij", "kl  o", "pqrst", "uvwxy"]);
}

fn ech_outside_scroll_region() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(cup(1, 1)).w(ech(4)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 2, &["    e", "fghij"]);
}

fn ech_stops_at_right_edge() {
    let mut t = Vt::new();
    t.w(cup(75, 1)).w("abcdef").w(cup(1, 2)).w("next");
    t.w(cup(78, 1)).w(ech(99));
    t.assert_rect(75, 1, 80, 1, &["abc   "]);
    t.assert_rect(1, 2, 4, 2, &["next"]);
}

fn ech_does_not_move_cursor() {
    let mut t = Vt::new();
    t.w("abcdef").w(cup(2, 1)).w(ech(3));
    t.assert_cursor(2, 1);
}

fn ech_does_not_shift_text() {
    let mut t = Vt::new();
    t.w("abcdefgh").w(cup(3, 1)).w(ech(2));
    t.assert_rect(1, 1, 8, 1, &["ab  efgh"]);
}

fn ech_respects_iso_protection() {
    let mut t = Vt::new();
    t.w("ab\x1bVc\x1bW").w(cup(1, 1)).w(ech(3));
    t.assert_rect(1, 1, 3, 1, &["  c"]);
}

// ---- ICH --------------------------------------------------------------------------------

fn ich_default_param() {
    let mut t = Vt::new();
    t.w(cup(1, 1)).w("abcdefg").w(cup(2, 1)).w("\x1b[@");
    t.assert_rect(1, 1, 8, 1, &["a bcdefg"]);
}

fn ich_explicit_param() {
    let mut t = Vt::new();
    t.w(cup(1, 1)).w("abcdefg").w(cup(2, 1)).w(ich(2));
    t.assert_rect(1, 1, 9, 1, &["a  bcdefg"]);
}

fn ich_zero_param_is_one() {
    let mut t = Vt::new();
    t.w("abc").w(cup(2, 1)).w(ich(0));
    t.assert_rect(1, 1, 4, 1, &["a bc"]);
}

fn ich_scroll_off_right_edge() {
    let mut t = Vt::new();
    t.w(cup(74, 1)).w("abcdefg").w(cup(75, 1)).w(ich(1));
    t.assert_rect(74, 1, 80, 1, &["a bcdef"]);
    t.assert_rect(1, 2, 1, 2, &[" "]);
}

fn ich_scroll_entirely_off_right_edge() {
    let mut t = Vt::new();
    t.w(cup(1, 1)).w("x".repeat(80)).w(cup(1, 1)).w(ich(80));
    assert_eq!(text(&t, 1), "");
    t.assert_rect(1, 2, 1, 2, &[" "]);
}

fn ich_does_not_move_cursor() {
    let mut t = Vt::new();
    t.w("abc").w(cup(2, 1)).w(ich(3));
    t.assert_cursor(2, 1);
}

fn ich_works_outside_top_bottom_margins() {
    let mut t = Vt::new();
    t.w("abcde")
        .w(stbm(2, 3))
        .w(cup(2, 1))
        .w(ich(1))
        .w(STBM_RESET);
    t.assert_rect(1, 1, 6, 1, &["a bcde"]);
}

fn ich_at_last_column() {
    let mut t = Vt::new();
    t.w(cup(79, 1)).w("ab").w(cup(80, 1)).w(ich(5));
    t.assert_rect(79, 1, 80, 1, &["a "]);
    t.assert_cursor(80, 1);
}

// ---- DCH --------------------------------------------------------------------------------

fn dch_default_param() {
    let mut t = Vt::new();
    t.w("abcd").w(cup(2, 1)).w("\x1b[P");
    t.assert_rect(1, 1, 4, 1, &["acd "]);
}

fn dch_explicit_param() {
    let mut t = Vt::new();
    t.w("abcd").w(cup(2, 1)).w(dch(2));
    t.assert_rect(1, 1, 4, 1, &["ad  "]);
}

fn dch_zero_param_is_one() {
    let mut t = Vt::new();
    t.w("abcd").w(cup(2, 1)).w(dch(0));
    t.assert_rect(1, 1, 4, 1, &["acd "]);
}

fn dch_works_outside_top_bottom_margin() {
    let mut t = Vt::new();
    t.w("abcde")
        .w(stbm(2, 3))
        .w(cup(1, 1))
        .w(dch(99))
        .w(STBM_RESET);
    t.assert_rect(1, 1, 5, 1, &["     "]);
}

fn dch_delete_more_than_remaining() {
    let mut t = Vt::new();
    t.w("abcdef").w(cup(3, 1)).w(dch(200)).w(cup(1, 2)).w("x");
    t.assert_rect(1, 1, 6, 2, &["ab    ", "x     "]);
}

fn dch_does_not_move_cursor() {
    let mut t = Vt::new();
    t.w("abcdef").w(cup(3, 1)).w(dch(2));
    t.assert_cursor(3, 1);
}

fn dch_at_last_column() {
    let mut t = Vt::new();
    t.w(cup(79, 1)).w("ab").w(cup(80, 1)).w(dch(1));
    t.assert_rect(79, 1, 80, 1, &["a "]);
}

fn dch_pulls_text_from_right_edge() {
    let mut t = Vt::new();
    t.w(cup(76, 1)).w("vwxyz").w(cup(70, 1)).w(dch(3));
    t.assert_rect(73, 1, 80, 1, &["vwxyz   "]);
}

// ---- IL ---------------------------------------------------------------------------------

fn il_default_param() {
    let mut t = Vt::new();
    prep_three(&mut t);
    t.w(cup(2, 3)).w("\x1b[L");
    t.assert_rect(1, 1, 5, 4, &["abcde", "fghij", "     ", "klmno"]);
}

fn il_explicit_param() {
    let mut t = Vt::new();
    prep_three(&mut t);
    t.w(cup(2, 3)).w(il(2));
    t.assert_rect(1, 1, 5, 5, &["abcde", "fghij", "     ", "     ", "klmno"]);
}

fn il_scrolls_off_bottom() {
    let mut t = Vt::new();
    prep_numbered(&mut t);
    t.w(il(1));
    let mut want = vec!["0001".to_owned(), "    ".to_owned()];
    want.extend((2..=23).map(|y| format!("{y:04}")));
    assert_eq!(numbered_col(&t), want, "\n{}", t.dump());
}

fn il_respects_scroll_region() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(cup(3, 2)).w(il(1)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "     ", "fghij", "klmno", "uvwxy"]);
}

fn il_respects_scroll_region_over() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(cup(3, 2)).w(il(99)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "     ", "     ", "     ", "uvwxy"]);
}

fn il_above_scroll_region() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(cup(1, 1)).w(il(1)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &FIVE);
}

fn il_below_scroll_region() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(cup(1, 5)).w(il(1)).w(STBM_RESET);
    t.assert_rect(
        1,
        1,
        5,
        6,
        &["abcde", "fghij", "klmno", "pqrst", "uvwxy", "     "],
    );
}

fn il_at_bottom_margin() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(cup(1, 4)).w(il(3)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "fghij", "klmno", "     ", "uvwxy"]);
}

/// DEC STD 070 / xterm: IL and DL leave the cursor on the left margin.
fn il_moves_cursor_to_left_margin() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(cup(4, 2)).w(il(1));
    t.assert_cursor(1, 2);
}

fn il_does_not_add_to_scrollback() {
    let mut t = Vt::new();
    prep_numbered(&mut t);
    t.w(cup(1, 1)).w(il(5));
    assert_eq!(
        t.t.history_size(),
        0,
        "lines pushed off the bottom are dropped"
    );
    t.assert_rect(1, 6, 4, 6, &["0001"]);
}

// ---- DL ---------------------------------------------------------------------------------

fn dl_default_param() {
    let mut t = Vt::new();
    prep_numbered(&mut t);
    t.w("\x1b[M");
    let mut want: Vec<String> = (1..=24)
        .filter(|&y| y != 2)
        .map(|y| format!("{y:04}"))
        .collect();
    want.push("    ".to_owned());
    assert_eq!(numbered_col(&t), want, "\n{}", t.dump());
}

fn dl_explicit_param() {
    let mut t = Vt::new();
    prep_numbered(&mut t);
    t.w(dl(2));
    let mut want: Vec<String> = (1..=24)
        .filter(|&y| !(2..=3).contains(&y))
        .map(|y| format!("{y:04}"))
        .collect();
    want.extend(["    ".to_owned(), "    ".to_owned()]);
    assert_eq!(numbered_col(&t), want, "\n{}", t.dump());
}

fn dl_delete_more_than_visible() {
    let mut t = Vt::new();
    prep_numbered(&mut t);
    t.w(dl(48));
    let mut want = vec!["0001".to_owned()];
    want.extend((0..23).map(|_| "    ".to_owned()));
    assert_eq!(numbered_col(&t), want, "\n{}", t.dump());
}

fn dl_in_scroll_region() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(cup(3, 2)).w(dl(1)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "klmno", "pqrst", "     ", "uvwxy"]);
}

fn dl_in_scroll_region_over() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(cup(3, 3)).w(dl(99)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "fghij", "     ", "     ", "uvwxy"]);
}

fn dl_outside_scroll_region() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(cup(3, 1)).w(dl(1)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &FIVE);
}

fn dl_below_scroll_region() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(cup(1, 6)).w("zzzzz");
    t.w(stbm(2, 4)).w(cup(3, 5)).w(dl(1)).w(STBM_RESET);
    t.assert_rect(
        1,
        1,
        5,
        6,
        &["abcde", "fghij", "klmno", "pqrst", "uvwxy", "zzzzz"],
    );
}

fn dl_moves_cursor_to_left_margin() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(cup(4, 2)).w(dl(1));
    t.assert_cursor(1, 2);
}

fn dl_does_not_add_to_scrollback() {
    let mut t = Vt::new();
    prep_numbered(&mut t);
    t.w(cup(1, 2)).w(dl(5));
    assert_eq!(
        t.t.history_size(),
        0,
        "deleted lines do not go to scrollback"
    );
    t.assert_rect(1, 1, 4, 2, &["0001", "0007"]);
}

// ---- REP --------------------------------------------------------------------------------

fn rep_default_param() {
    let mut t = Vt::new();
    t.w("a\x1b[b");
    t.assert_rect(1, 1, 3, 1, &["aa "]);
    t.assert_cursor(3, 1);
}

fn rep_explicit_param() {
    let mut t = Vt::new();
    t.w("a").w(rep(2));
    t.assert_rect(1, 1, 4, 1, &["aaa "]);
}

fn rep_zero_param_is_one() {
    let mut t = Vt::new();
    t.w("a").w(rep(0));
    t.assert_rect(1, 1, 3, 1, &["aa "]);
}

fn rep_respects_top_bottom_margins() {
    let mut t = Vt::new();
    t.w(stbm(2, 4)).w(cup(78, 4)).w("a").w(rep(3));
    t.assert_rect(77, 3, 80, 3, &[" aaa"]);
    t.assert_rect(1, 4, 2, 4, &["a "]);
    t.assert_cursor(2, 4);
}

fn rep_wraps_at_right_edge() {
    let mut t = Vt::new();
    t.w(cup(79, 1)).w("x").w(rep(3));
    t.assert_rect(79, 1, 80, 1, &["xx"]);
    t.assert_rect(1, 2, 3, 2, &["xx "]);
}

fn rep_wide_char() {
    let mut t = Vt::new();
    t.w("あ").w(rep(2));
    assert_eq!(text(&t, 1), "あああ");
    t.assert_cursor(7, 1);
    assert_no_split_wide(&t, 1);
}

fn rep_without_preceding_char_is_noop() {
    let mut t = Vt::new();
    t.w(rep(5));
    t.assert_screen(&[]);
    t.assert_cursor(1, 1);
}

fn rep_keeps_attributes() {
    let mut t = Vt::new();
    t.w(sgr("41")).w("a").w(rep(2)).w(sgr("0"));
    for x in 1..=3 {
        assert_eq!(t.bg(x, 1), RED, "cell {x}");
    }
}

// ---- DECALN -----------------------------------------------------------------------------

fn decaln_fills_screen() {
    let mut t = Vt::new();
    t.w("hello").w(DECALN);
    let row = "E".repeat(80);
    let want: Vec<&str> = (0..24).map(|_| row.as_str()).collect();
    t.assert_screen(&want);
}

fn decaln_moves_cursor_home() {
    let mut t = Vt::new();
    t.w(cup(5, 5)).w(DECALN);
    t.assert_cursor(1, 1);
}

fn decaln_clears_margins() {
    let mut t = Vt::new();
    t.w(stbm(4, 5)).w(DECALN);
    t.w(cup(2, 4)).w(cuu(1));
    t.assert_cursor(2, 3);
    t.w(cup(2, 5)).w(cud(1));
    t.assert_cursor(2, 6);
}

// ---- IRM --------------------------------------------------------------------------------

fn sm_irm() {
    let mut t = Vt::new();
    t.w("abc").w(cup(1, 1)).w(sm(IRM)).w("X");
    t.assert_rect(1, 1, 4, 1, &["Xabc"]);
    t.assert_cursor(2, 1);
}

fn sm_irm_does_not_wrap_unless_cursor_at_margin() {
    let mut t = Vt::new();
    t.w("a".repeat(79)).w("b").w(cup(1, 1)).w(sm(IRM));
    t.assert_rect(1, 2, 1, 2, &[" "]);
    t.w("X");
    t.assert_rect(1, 2, 1, 2, &[" "]);
    t.w(cup(80, 1)).w("YZ");
    t.assert_rect(1, 2, 1, 2, &["Z"]);
}

fn rm_irm() {
    let mut t = Vt::new();
    t.w(sm(IRM)).w(cup(1, 1)).w("X").w(cup(1, 1)).w("W");
    t.w(cup(1, 1)).w(rm(IRM)).w("YZ");
    t.assert_rect(1, 1, 2, 1, &["YZ"]);
}

fn irm_pushes_text_off_right_edge() {
    let mut t = Vt::new();
    t.w("a".repeat(79)).w("b").w(cup(1, 1)).w(sm(IRM)).w("XY");
    t.assert_rect(1, 1, 3, 1, &["XYa"]);
    t.assert_rect(80, 1, 80, 1, &["a"]);
    t.assert_rect(1, 2, 1, 2, &[" "]);
}

fn irm_wide_char_inserts_two_cells() {
    let mut t = Vt::new();
    t.w("abc").w(cup(2, 1)).w(sm(IRM)).w("あ");
    assert_eq!(text(&t, 1), "aあbc");
    t.assert_rect(4, 1, 5, 1, &["bc"]);
    t.assert_cursor(4, 1);
    assert_no_split_wide(&t, 1);
}

fn irm_decrqm() {
    let mut t = Vt::new();
    assert_eq!(t.decrqm(IRM, false), 2);
    t.w(sm(IRM));
    assert_eq!(t.decrqm(IRM, false), 1);
    t.w(rm(IRM));
    assert_eq!(t.decrqm(IRM, false), 2);
}

// ---- BCE --------------------------------------------------------------------------------

#[track_caller]
fn assert_bg(t: &Vt, x1: usize, x2: usize, y: usize, want: Color) {
    for x in x1..=x2 {
        assert_eq!(t.bg(x, y), want, "bg at ({x},{y})\n{}", t.dump());
    }
}

fn ed_respects_bce() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(cup(3, 3))
        .w(sgr("41"))
        .w(ed(0))
        .w(sgr("44"))
        .w(ed(1))
        .w(sgr("0"));
    assert_bg(&t, 4, 80, 3, RED);
    assert_bg(&t, 1, 80, 24, RED);
    assert_bg(&t, 1, 3, 3, BLUE);
    assert_bg(&t, 1, 80, 1, BLUE);
    assert_bg(&t, 1, 80, 2, BLUE);
    t.w(sgr("42")).w(ed(2)).w(sgr("0"));
    assert_bg(&t, 1, 80, 12, Color::Indexed(2));
}

fn el_respects_bce() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(sgr("41")).w(el(2)).w(sgr("0"));
    assert_bg(&t, 1, 80, 2, RED);
    assert_bg(&t, 1, 80, 1, Color::Bg);
}

fn ech_respects_bce() {
    let mut t = Vt::new();
    t.w("abcdef")
        .w(cup(2, 1))
        .w(sgr("41"))
        .w(ech(3))
        .w(sgr("0"));
    assert_bg(&t, 2, 4, 1, RED);
    assert_bg(&t, 5, 6, 1, Color::Bg);
    assert_bg(&t, 1, 1, 1, Color::Bg);
}

fn ich_respects_bce() {
    let mut t = Vt::new();
    t.w("abcdef")
        .w(cup(2, 1))
        .w(sgr("41"))
        .w(ich(2))
        .w(sgr("0"));
    t.assert_rect(1, 1, 8, 1, &["a  bcdef"]);
    assert_bg(&t, 2, 3, 1, RED);
    assert_bg(&t, 4, 8, 1, Color::Bg);
}

fn dch_respects_bce() {
    let mut t = Vt::new();
    t.w("abcdef")
        .w(cup(2, 1))
        .w(sgr("41"))
        .w(dch(2))
        .w(sgr("0"));
    t.assert_rect(1, 1, 4, 1, &["adef"]);
    assert_bg(&t, 1, 4, 1, Color::Bg);
    assert_bg(&t, 79, 80, 1, RED);
}

fn il_respects_bce() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(sgr("41")).w(il(1)).w(sgr("0"));
    assert_bg(&t, 1, 80, 2, RED);
    assert_bg(&t, 1, 80, 3, Color::Bg);
}

fn dl_respects_bce() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(sgr("41")).w(dl(1)).w(sgr("0"));
    assert_bg(&t, 1, 80, 24, RED);
    assert_bg(&t, 1, 80, 2, Color::Bg);
}

fn su_respects_bce() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(sgr("41")).w(su(2)).w(sgr("0"));
    assert_bg(&t, 1, 80, 23, RED);
    assert_bg(&t, 1, 80, 24, RED);
    assert_bg(&t, 1, 80, 1, Color::Bg);
}

fn sd_respects_bce() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(sgr("41")).w(sd(2)).w(sgr("0"));
    assert_bg(&t, 1, 80, 1, RED);
    assert_bg(&t, 1, 80, 2, RED);
    assert_bg(&t, 1, 80, 3, Color::Bg);
}

fn lf_scroll_respects_bce() {
    let mut t = Vt::new();
    t.w(cup(1, 24)).w(sgr("41")).w("\n").w(sgr("0"));
    assert_bg(&t, 1, 80, 24, RED);
    assert_bg(&t, 1, 80, 23, Color::Bg);
}

/// BCE copies only the background: underline, inverse and the like are not erased in.
fn bce_does_not_copy_other_attributes() {
    let mut t = Vt::new();
    t.w("abcdef")
        .w(cup(1, 1))
        .w(sgr("4;1;41"))
        .w(el(0))
        .w(sgr("0"));
    assert_bg(&t, 1, 80, 1, RED);
    let f = t.flags(3, 1);
    assert!(
        !f.intersects(CellFlags::UNDERLINE | CellFlags::BOLD),
        "erased cell flags {f:?}"
    );
    assert_eq!(t.ch(3, 1), ' ');
}

fn bce_default_bg_after_sgr_reset() {
    let mut t = Vt::new();
    t.w(sgr("41")).w(sgr("0")).w("abc").w(cup(1, 1)).w(el(2));
    assert_bg(&t, 1, 80, 1, Color::Bg);
    t.w(sgr("31")).w(el(2)).w(sgr("0"));
    assert_bg(&t, 1, 80, 1, Color::Bg);
}

// ---- wide characters --------------------------------------------------------------------

/// `aあbc`: 'a' at 1, the wide char at 2-3, 'b' at 4, 'c' at 5.
fn prep_wide_line(t: &mut Vt) {
    t.w(cup(1, 1)).w("aあbc");
    assert!(
        t.flags(2, 1).contains(CellFlags::WIDE_CHAR),
        "setup\n{}",
        t.dump()
    );
}

fn ech_on_left_half_of_wide_char() {
    let mut t = Vt::new();
    prep_wide_line(&mut t);
    t.w(cup(2, 1)).w(ech(1));
    t.assert_rect(1, 1, 5, 1, &["a  bc"]);
    assert_no_split_wide(&t, 1);
}

/// xterm widens an erase that starts on a right half to cover the whole glyph.
fn ech_on_right_half_of_wide_char() {
    let mut t = Vt::new();
    prep_wide_line(&mut t);
    t.w(cup(3, 1)).w(ech(1));
    t.assert_rect(1, 1, 5, 1, &["a  bc"]);
    assert_no_split_wide(&t, 1);
}

fn ech_ending_on_left_half_of_wide_char() {
    let mut t = Vt::new();
    prep_wide_line(&mut t);
    t.w(cup(1, 1)).w(ech(2));
    t.assert_rect(1, 1, 5, 1, &["   bc"]);
    assert_no_split_wide(&t, 1);
}

fn ich_on_left_half_shifts_wide_char() {
    let mut t = Vt::new();
    prep_wide_line(&mut t);
    t.w(cup(2, 1)).w(ich(1));
    assert_eq!(text(&t, 1), "a あbc");
    assert!(t.flags(3, 1).contains(CellFlags::WIDE_CHAR));
    assert_no_split_wide(&t, 1);
}

fn ich_on_right_half_of_wide_char() {
    let mut t = Vt::new();
    prep_wide_line(&mut t);
    t.w(cup(3, 1)).w(ich(1));
    assert_no_split_wide(&t, 1);
    t.assert_rect(1, 1, 1, 1, &["a"]);
    t.assert_rect(5, 1, 6, 1, &["bc"]);
}

fn ich_pushes_wide_char_off_right_edge() {
    let mut t = Vt::new();
    t.w(cup(78, 1)).w("aあ");
    assert!(
        t.flags(79, 1).contains(CellFlags::WIDE_CHAR),
        "setup\n{}",
        t.dump()
    );
    t.w(cup(1, 1)).w(ich(1));
    assert_no_split_wide(&t, 1);
    t.assert_rect(79, 1, 80, 1, &["a "]);
    t.assert_rect(1, 2, 1, 2, &[" "]);
}

fn dch_on_left_half_of_wide_char() {
    let mut t = Vt::new();
    prep_wide_line(&mut t);
    t.w(cup(2, 1)).w(dch(1));
    assert_no_split_wide(&t, 1);
    assert!(!text(&t, 1).contains('あ'), "\n{}", t.dump());
    assert!(text(&t, 1).ends_with("bc"));
    t.assert_rect(1, 1, 1, 1, &["a"]);
}

fn dch_on_right_half_of_wide_char() {
    let mut t = Vt::new();
    prep_wide_line(&mut t);
    t.w(cup(3, 1)).w(dch(1));
    assert_no_split_wide(&t, 1);
    assert!(!text(&t, 1).contains('あ'), "\n{}", t.dump());
    assert!(text(&t, 1).ends_with("bc"));
    t.assert_rect(1, 1, 1, 1, &["a"]);
}

fn dch_splitting_wide_char_at_end_of_range() {
    let mut t = Vt::new();
    prep_wide_line(&mut t);
    t.w(cup(1, 1)).w(dch(2));
    assert_no_split_wide(&t, 1);
    assert!(!text(&t, 1).contains('あ'), "\n{}", t.dump());
    assert!(text(&t, 1).ends_with("bc"));
}

fn el_0_on_right_half_of_wide_char() {
    let mut t = Vt::new();
    prep_wide_line(&mut t);
    t.w(cup(3, 1)).w(el(0));
    t.assert_rect(1, 1, 5, 1, &["a    "]);
    assert_no_split_wide(&t, 1);
}

fn el_1_on_left_half_of_wide_char() {
    let mut t = Vt::new();
    prep_wide_line(&mut t);
    t.w(cup(2, 1)).w(el(1));
    t.assert_rect(1, 1, 5, 1, &["   bc"]);
    assert_no_split_wide(&t, 1);
}

// ---- unsupported DEC operations ---------------------------------------------------------

fn decsca_is_ignored() {
    let mut t = Vt::new();
    t.w("ab").w("\x1b[1\"q").w("c").w("\x1b[0\"q");
    t.assert_rect(1, 1, 3, 1, &["abc"]);
    t.assert_cursor(4, 1);
    t.w(cup(1, 1)).w(ech(3));
    t.assert_rect(1, 1, 3, 1, &["   "]);
}

fn decsed_is_noop() {
    assert_noop("\x1b[?0J");
    assert_noop("\x1b[?1J");
    assert_noop("\x1b[?2J");
}

fn decsel_is_noop() {
    assert_noop("\x1b[?0K");
    assert_noop("\x1b[?2K");
}

fn decsera_is_noop() {
    assert_noop("\x1b[1;1;5;5${");
}

fn decera_is_noop() {
    assert_noop("\x1b[1;1;5;5$z");
}

fn decfra_is_noop() {
    assert_noop("\x1b[88;1;1;5;5$x");
}

fn deccra_is_noop() {
    assert_noop("\x1b[1;1;2;5;1;4;1;1$v");
}

fn decic_is_noop() {
    assert_noop("\x1b[2'}");
}

fn decdc_is_noop() {
    assert_noop("\x1b[2'~");
}

fn decbi_is_noop() {
    assert_noop("\x1b6");
}

fn decfi_is_noop() {
    assert_noop("\x1b9");
}
