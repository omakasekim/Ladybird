//! Cursor movement: CUP/HVP, CUU/CUD/CUF/CUB, CNL/CPL, CHA/HPA/HPR, VPA/VPR, BS, CR, LF/VT/FF,
//! IND/NEL/RI, DECSC/DECRC and SCOSC/SCORC (esctest cup, hvp, cuu, cud, cuf, cub, cnl, cpl,
//! cha, hpa, hpr, vpa, vpr, bs, cr, lf, vt, ff, ind, nel, ri, save_restore_cursor).
//!
//! esctest variants that need left/right margins (DECSLRM) are covered once, as "not
//! supported", in `margins.rs`; here they are reduced to their top/bottom-margin part.

use crate::case;
use crate::esc::*;
use crate::suite::{Case, Expect::*};
use crate::vt::Vt;

pub fn cases() -> Vec<Case> {
    vec![
        case!(Cursor, Pass, cup_default_params),
        case!(Cursor, Pass, cup_row_only),
        case!(Cursor, Pass, cup_column_only),
        case!(Cursor, Pass, cup_zero_is_treated_as_one),
        case!(Cursor, Pass, cup_out_of_bounds_params),
        case!(Cursor, Pass, cup_respects_origin_mode),
        case!(Cursor, Pass, hvp_default_params),
        case!(Cursor, Pass, hvp_out_of_bounds_params),
        case!(Cursor, Pass, hvp_respects_origin_mode),
        case!(Cursor, Pass, cuu_default_param),
        case!(Cursor, Pass, cuu_explicit_param),
        case!(Cursor, Pass, cuu_stops_at_top_line),
        case!(
            Cursor,
            Pass,
            cuu_stops_at_top_line_when_begun_above_scroll_region
        ),
        case!(Cursor, Pass, cuu_stops_at_top_margin_in_scroll_region),
        case!(Cursor, Pass, cuu_in_origin_mode_stays_in_region),
        case!(Cursor, Pass, cud_default_param),
        case!(Cursor, Pass, cud_explicit_param),
        case!(Cursor, Pass, cud_stops_at_bottom_line),
        case!(
            Cursor,
            Pass,
            cud_stops_at_bottom_line_when_begun_below_scroll_region
        ),
        case!(Cursor, Pass, cud_stops_at_bottom_margin_in_scroll_region),
        case!(Cursor, Pass, cuf_default_param),
        case!(Cursor, Pass, cuf_explicit_param),
        case!(Cursor, Pass, cuf_stops_at_right_side),
        case!(Cursor, Pass, cub_default_param),
        case!(Cursor, Pass, cub_explicit_param),
        case!(Cursor, Pass, cub_stops_at_left_edge),
        case!(Cursor, Pass, cub_after_pending_wrap),
        case!(Cursor, Pass, cnl_default_param),
        case!(Cursor, Pass, cnl_explicit_param),
        case!(Cursor, Pass, cnl_stops_at_bottom_line),
        case!(Cursor, Pass, cnl_stops_at_bottom_margin_in_scroll_region),
        case!(Cursor, Pass, cpl_default_param),
        case!(Cursor, Pass, cpl_explicit_param),
        case!(Cursor, Pass, cpl_stops_at_top_line),
        case!(Cursor, Pass, cpl_stops_at_top_margin_in_scroll_region),
        case!(Cursor, Pass, cha_default_param),
        case!(Cursor, Pass, cha_explicit_param),
        case!(Cursor, Pass, cha_out_of_bounds_large),
        case!(Cursor, Pass, cha_zero_param),
        case!(Cursor, Pass, cha_in_origin_mode_keeps_row),
        case!(Cursor, Pass, hpa_default_params),
        case!(Cursor, Pass, hpa_stops_at_right_edge),
        case!(Cursor, Pass, hpa_does_not_change_row),
        case!(Cursor, Pass, hpr_default_params),
        case!(Cursor, Pass, hpr_stops_at_right_edge),
        case!(Cursor, Pass, hpr_does_not_change_row),
        case!(Cursor, Pass, vpa_default_params),
        case!(Cursor, Pass, vpa_stops_at_bottom_edge),
        case!(Cursor, Pass, vpa_does_not_change_column),
        case!(Cursor, Pass, vpa_respects_origin_mode),
        case!(Cursor, Pass, vpr_default_params),
        case!(Cursor, Pass, vpr_stops_at_bottom_edge),
        case!(Cursor, Pass, vpr_does_not_change_column),
        case!(Cursor, Pass, bs_basic),
        case!(Cursor, Pass, bs_no_wrap_by_default),
        case!(Cursor, Pass, bs_stops_at_origin),
        case!(Cursor, Pass, bs_cursor_starts_in_do_wrap_position),
        case!(
            Cursor,
            Unsupported("reverse wraparound (DECSET 45) is not implemented: BS stops at column 1"),
            bs_reverse_wrap_not_supported
        ),
        case!(Cursor, Pass, cr_basic),
        case!(Cursor, Pass, cr_clears_pending_wrap),
        case!(Cursor, Pass, lf_basic),
        case!(Cursor, Pass, lf_scrolls),
        case!(
            Cursor,
            Pass,
            lf_stops_at_bottom_line_when_begun_below_scroll_region
        ),
        case!(Cursor, Pass, lf_with_lnm_does_cr),
        case!(Cursor, Pass, vt_and_ff_act_like_lf),
        case!(Cursor, Pass, ind_basic),
        case!(Cursor, Pass, ind_scrolls),
        case!(
            Cursor,
            Pass,
            ind_scrolls_in_top_bottom_region_starting_above
        ),
        case!(
            Cursor,
            Pass,
            ind_scrolls_in_top_bottom_region_starting_within
        ),
        case!(
            Cursor,
            Pass,
            ind_stops_at_bottom_line_when_begun_below_scroll_region
        ),
        case!(Cursor, Pass, nel_basic),
        case!(Cursor, Pass, nel_scrolls),
        case!(Cursor, Pass, nel_scrolls_in_top_bottom_region),
        case!(Cursor, Pass, ri_basic),
        case!(Cursor, Pass, ri_scrolls),
        case!(Cursor, Pass, ri_scrolls_in_top_bottom_region_starting_below),
        case!(
            Cursor,
            Pass,
            ri_scrolls_in_top_bottom_region_starting_within
        ),
        case!(
            Cursor,
            Pass,
            ri_stops_at_top_line_when_begun_above_scroll_region
        ),
        case!(
            Cursor,
            Policy(
                "C1 controls encoded as UTF-8 (U+0080..U+009F) are ignored, not executed: U+009B would otherwise be a CSI that filters stripping ESC miss"
            ),
            c1_controls_in_utf8_are_ignored
        ),
        case!(Cursor, Pass, decsc_save_restore_cursor_basic),
        case!(Cursor, Pass, decsc_move_to_home_when_not_saved),
        case!(Cursor, Pass, decsc_resets_origin_mode),
        case!(Cursor, Pass, decsc_saves_attributes),
        case!(Cursor, Pass, decsc_saves_charsets),
        case!(Cursor, Pass, decsc_alt_vs_main),
        case!(Cursor, Pass, decsc_insert_not_affected),
        case!(Cursor, Pass, decsc_saves_pending_wrap),
        case!(Cursor, Pass, scosc_save_restore_cursor_basic),
    ]
}

// ---- CUP / HVP --------------------------------------------------------------------------

fn cup_default_params() {
    let mut t = Vt::new();
    t.w(cup(6, 3));
    t.assert_cursor(6, 3);
    t.w("\x1b[H");
    t.assert_cursor(1, 1);
}

fn cup_row_only() {
    let mut t = Vt::new();
    t.w(cup(6, 3)).w("\x1b[2H");
    t.assert_cursor(1, 2);
}

fn cup_column_only() {
    let mut t = Vt::new();
    t.w(cup(6, 3)).w("\x1b[;2H");
    t.assert_cursor(2, 1);
}

fn cup_zero_is_treated_as_one() {
    let mut t = Vt::new();
    t.w(cup(6, 3)).w("\x1b[0;0H");
    t.assert_cursor(1, 1);
}

fn cup_out_of_bounds_params() {
    let mut t = Vt::new();
    t.w(cup(90, 34));
    t.assert_cursor(80, 24);
}

/// DECOM: CUP is relative to the top margin, and is clamped to the region.
fn cup_respects_origin_mode() {
    let mut t = Vt::new();
    t.w(stbm(6, 11)).w(cup(7, 9));
    t.assert_cursor(7, 9);
    t.w(decset(DECOM)).w(cup(1, 1));
    assert_eq!(t.cpr(), (1, 1), "CPR is relative to the origin in DECOM");
    assert_eq!(t.cursor(), (1, 6));
    t.w("X").w(cup(1, 99));
    assert_eq!(
        t.cursor(),
        (1, 11),
        "CUP is clamped to the bottom margin in DECOM"
    );
    t.w(decreset(DECOM)).w(STBM_RESET);
    t.assert_rect(1, 6, 1, 6, &["X"]);
}

fn hvp_default_params() {
    let mut t = Vt::new();
    t.w(hvp(6, 3)).w("\x1b[f");
    t.assert_cursor(1, 1);
    t.w("\x1b[2f");
    t.assert_cursor(1, 2);
    t.w("\x1b[;2f");
    t.assert_cursor(2, 1);
}

fn hvp_out_of_bounds_params() {
    let mut t = Vt::new();
    t.w(hvp(90, 34));
    t.assert_cursor(80, 24);
}

fn hvp_respects_origin_mode() {
    let mut t = Vt::new();
    t.w(stbm(6, 11)).w(decset(DECOM)).w(hvp(3, 2)).w("X");
    t.w(decreset(DECOM)).w(STBM_RESET);
    t.assert_rect(3, 7, 3, 7, &["X"]);
}

// ---- CUU / CUD / CUF / CUB --------------------------------------------------------------

fn cuu_default_param() {
    let mut t = Vt::new();
    t.w(cup(5, 3)).w("\x1b[A");
    t.assert_cursor(5, 2);
}

fn cuu_explicit_param() {
    let mut t = Vt::new();
    t.w(cup(1, 3)).w(cuu(2));
    t.assert_cursor(1, 1);
}

fn cuu_stops_at_top_line() {
    let mut t = Vt::new();
    t.w(cup(1, 3)).w(cuu(99));
    t.assert_cursor(1, 1);
}

fn cuu_stops_at_top_line_when_begun_above_scroll_region() {
    let mut t = Vt::new();
    t.w(stbm(4, 5)).w(cup(1, 3)).w(cuu(99));
    t.assert_cursor(1, 1);
}

fn cuu_stops_at_top_margin_in_scroll_region() {
    let mut t = Vt::new();
    t.w(stbm(2, 4)).w(cup(1, 3)).w(cuu(99));
    t.assert_cursor(1, 2);
}

/// In origin mode CUU is still relative to where the cursor is (not re-offset by the margin).
fn cuu_in_origin_mode_stays_in_region() {
    let mut t = Vt::new();
    t.w(stbm(5, 10)).w(decset(DECOM)).w(cup(3, 4)); // absolute row 8
    t.w(cuu(1));
    assert_eq!(
        t.cursor(),
        (3, 7),
        "CUU 1 from row 8 in DECOM\n{}",
        t.dump()
    );
    t.w(cuu(99));
    assert_eq!(
        t.cursor(),
        (3, 5),
        "CUU stops at the top margin\n{}",
        t.dump()
    );
    t.w(cud(99));
    assert_eq!(
        t.cursor(),
        (3, 10),
        "CUD stops at the bottom margin\n{}",
        t.dump()
    );
}

fn cud_default_param() {
    let mut t = Vt::new();
    t.w(cup(5, 3)).w("\x1b[B");
    t.assert_cursor(5, 4);
}

fn cud_explicit_param() {
    let mut t = Vt::new();
    t.w(cup(1, 3)).w(cud(2));
    t.assert_cursor(1, 5);
}

fn cud_stops_at_bottom_line() {
    let mut t = Vt::new();
    t.w(cup(1, 3)).w(cud(99));
    t.assert_cursor(1, 24);
}

fn cud_stops_at_bottom_line_when_begun_below_scroll_region() {
    let mut t = Vt::new();
    t.w(stbm(4, 5)).w(cup(1, 6)).w(cud(99));
    t.assert_cursor(1, 24);
}

fn cud_stops_at_bottom_margin_in_scroll_region() {
    let mut t = Vt::new();
    t.w(stbm(2, 4)).w(cup(1, 3)).w(cud(99));
    t.assert_cursor(1, 4);
}

fn cuf_default_param() {
    let mut t = Vt::new();
    t.w(cup(1, 1)).w("\x1b[C");
    t.assert_cursor(2, 1);
}

fn cuf_explicit_param() {
    let mut t = Vt::new();
    t.w(cup(1, 2)).w(cuf(2));
    t.assert_cursor(3, 2);
}

fn cuf_stops_at_right_side() {
    let mut t = Vt::new();
    t.w(cup(5, 1)).w(cuf(200));
    t.assert_cursor(80, 1);
}

fn cub_default_param() {
    let mut t = Vt::new();
    t.w(cup(5, 3)).w("\x1b[D");
    t.assert_cursor(4, 3);
}

fn cub_explicit_param() {
    let mut t = Vt::new();
    t.w(cup(5, 4)).w(cub(2));
    t.assert_cursor(3, 4);
}

fn cub_stops_at_left_edge() {
    let mut t = Vt::new();
    t.w(cup(5, 3)).w(cub(99));
    t.assert_cursor(1, 3);
}

/// xterm: CUB from the pending-wrap state starts at the last column and clears the flag.
fn cub_after_pending_wrap() {
    let mut t = Vt::new();
    t.w(cup(79, 1)).w("ab");
    assert!(t.pending_wrap());
    t.w(cub(1)).w("X");
    t.assert_rect(78, 1, 80, 1, &[" Xb"]);
    t.assert_cursor(80, 1);
    assert!(!t.pending_wrap());
}

// ---- CNL / CPL --------------------------------------------------------------------------

fn cnl_default_param() {
    let mut t = Vt::new();
    t.w(cup(5, 3)).w("\x1b[E");
    t.assert_cursor(1, 4);
}

fn cnl_explicit_param() {
    let mut t = Vt::new();
    t.w(cup(6, 3)).w(cnl(2));
    t.assert_cursor(1, 5);
}

fn cnl_stops_at_bottom_line() {
    let mut t = Vt::new();
    t.w(cup(6, 3)).w(cnl(24));
    t.assert_cursor(1, 24);
}

fn cnl_stops_at_bottom_margin_in_scroll_region() {
    let mut t = Vt::new();
    t.w(stbm(2, 4)).w(cup(7, 3)).w(cnl(99));
    t.assert_cursor(1, 4);
}

fn cpl_default_param() {
    let mut t = Vt::new();
    t.w(cup(5, 3)).w("\x1b[F");
    t.assert_cursor(1, 2);
}

fn cpl_explicit_param() {
    let mut t = Vt::new();
    t.w(cup(6, 5)).w(cpl(2));
    t.assert_cursor(1, 3);
}

fn cpl_stops_at_top_line() {
    let mut t = Vt::new();
    t.w(cup(6, 3)).w(cpl(99));
    t.assert_cursor(1, 1);
}

fn cpl_stops_at_top_margin_in_scroll_region() {
    let mut t = Vt::new();
    t.w(stbm(2, 4)).w(cup(7, 3)).w(cpl(99));
    t.assert_cursor(1, 2);
}

// ---- CHA / HPA / HPR / VPA / VPR --------------------------------------------------------

fn cha_default_param() {
    let mut t = Vt::new();
    t.w(cup(5, 3)).w("\x1b[G");
    t.assert_cursor(1, 3);
}

fn cha_explicit_param() {
    let mut t = Vt::new();
    t.w(cup(5, 3)).w(cha(10));
    t.assert_cursor(10, 3);
}

fn cha_out_of_bounds_large() {
    let mut t = Vt::new();
    t.w(cup(5, 3)).w(cha(9999));
    t.assert_cursor(80, 3);
}

fn cha_zero_param() {
    let mut t = Vt::new();
    t.w(cup(5, 3)).w(cha(0));
    t.assert_cursor(1, 3);
}

/// CHA only changes the column, also in origin mode (alacritty re-applied the margin offset to
/// the row, moving the cursor down).
fn cha_in_origin_mode_keeps_row() {
    let mut t = Vt::new();
    t.w(stbm(6, 11))
        .w(decset(DECOM))
        .w(cup(2, 1))
        .w(cha(1))
        .w("X");
    t.w(hpa(4)).w("Y");
    t.w(decreset(DECOM)).w(STBM_RESET);
    t.assert_rect(1, 6, 5, 6, &["X  Y "]);
}

fn hpa_default_params() {
    let mut t = Vt::new();
    t.w(cup(6, 1)).w("\x1b[`");
    t.assert_cursor(1, 1);
}

fn hpa_stops_at_right_edge() {
    let mut t = Vt::new();
    t.w(cup(5, 6)).w(hpa(90));
    t.assert_cursor(80, 6);
}

fn hpa_does_not_change_row() {
    let mut t = Vt::new();
    t.w(cup(5, 6)).w(hpa(2));
    t.assert_cursor(2, 6);
}

fn hpr_default_params() {
    let mut t = Vt::new();
    t.w(cup(6, 1)).w("\x1b[a");
    t.assert_cursor(7, 1);
}

fn hpr_stops_at_right_edge() {
    let mut t = Vt::new();
    t.w(cup(5, 6)).w(hpr(90));
    t.assert_cursor(80, 6);
}

fn hpr_does_not_change_row() {
    let mut t = Vt::new();
    t.w(cup(5, 6)).w(hpr(2));
    t.assert_cursor(7, 6);
}

fn vpa_default_params() {
    let mut t = Vt::new();
    t.w(vpa(6));
    assert_eq!(t.cpr().1, 6);
    t.w("\x1b[d");
    assert_eq!(t.cpr().1, 1);
}

fn vpa_stops_at_bottom_edge() {
    let mut t = Vt::new();
    t.w(cup(5, 6)).w(vpa(34));
    t.assert_cursor(5, 24);
}

fn vpa_does_not_change_column() {
    let mut t = Vt::new();
    t.w(cup(5, 6)).w(vpa(2));
    t.assert_cursor(5, 2);
}

fn vpa_respects_origin_mode() {
    let mut t = Vt::new();
    t.w(stbm(6, 11))
        .w(decset(DECOM))
        .w(cup(2, 1))
        .w(vpa(2))
        .w("X");
    t.w(vpa(99)).w("Y");
    t.w(decreset(DECOM)).w(STBM_RESET);
    t.assert_rect(2, 7, 2, 7, &["X"]);
    t.assert_rect(3, 11, 3, 11, &["Y"]);
}

fn vpr_default_params() {
    let mut t = Vt::new();
    t.w(cup(1, 5)).w("\x1b[e");
    t.assert_cursor(1, 6);
}

fn vpr_stops_at_bottom_edge() {
    let mut t = Vt::new();
    t.w(cup(5, 6)).w(vpr(34));
    t.assert_cursor(5, 24);
}

fn vpr_does_not_change_column() {
    let mut t = Vt::new();
    t.w(cup(5, 6)).w(vpr(2));
    t.assert_cursor(5, 8);
}

// ---- BS / CR / LF -----------------------------------------------------------------------

fn bs_basic() {
    let mut t = Vt::new();
    t.w(cup(3, 3)).w(BS);
    t.assert_cursor(2, 3);
}

fn bs_no_wrap_by_default() {
    let mut t = Vt::new();
    t.w(cup(1, 3)).w(BS);
    t.assert_cursor(1, 3);
}

fn bs_stops_at_origin() {
    let mut t = Vt::new();
    t.w(cup(1, 1)).w(BS);
    t.assert_cursor(1, 1);
}

/// BS from the pending-wrap state moves to the second-to-last column.
fn bs_cursor_starts_in_do_wrap_position() {
    let mut t = Vt::new();
    t.w(cup(79, 1)).w("ab").w(BS).w("X");
    t.assert_rect(79, 1, 80, 1, &["Xb"]);
}

fn bs_reverse_wrap_not_supported() {
    let mut t = Vt::new();
    assert_eq!(
        t.decrqm(REVERSE_WRAP, true),
        0,
        "DECRQM ?45 says not recognized"
    );
    t.w(decset(DECAWM))
        .w(decset(REVERSE_WRAP))
        .w(cup(1, 3))
        .w(BS);
    t.assert_cursor(1, 3);
}

fn cr_basic() {
    let mut t = Vt::new();
    t.w(cup(3, 3)).w(CR);
    t.assert_cursor(1, 3);
}

fn cr_clears_pending_wrap() {
    let mut t = Vt::new();
    t.w(cup(80, 1)).w("a").w(CR).w("b");
    t.assert_rect(1, 1, 1, 2, &["b", " "]);
}

fn lf_basic() {
    let mut t = Vt::new();
    t.w(cup(5, 3)).w(LF);
    t.assert_cursor(5, 4);
}

fn lf_scrolls() {
    let mut t = Vt::new();
    t.w(cup(2, 23))
        .w("a")
        .w(cup(2, 24))
        .w("b")
        .w(cup(2, 23))
        .w(LF);
    t.assert_cursor(2, 24);
    t.assert_rect(2, 22, 2, 24, &[" ", "a", "b"]);
    t.w(LF);
    t.assert_cursor(2, 24);
    t.assert_rect(2, 22, 2, 24, &["a", "b", " "]);
}

fn lf_stops_at_bottom_line_when_begun_below_scroll_region() {
    let mut t = Vt::new();
    t.w(stbm(4, 5)).w(cup(1, 6)).w("x");
    for _ in 0..24 {
        t.w(LF);
    }
    assert_eq!(t.cursor().1, 24);
    t.assert_rect(1, 6, 1, 6, &["x"]);
}

fn lf_with_lnm_does_cr() {
    let mut t = Vt::new();
    t.w(sm(LNM)).w(cup(5, 3)).w(LF);
    t.assert_cursor(1, 4);
    t.w(rm(LNM)).w(cup(5, 3)).w(LF);
    t.assert_cursor(5, 4);
}

fn vt_and_ff_act_like_lf() {
    let mut t = Vt::new();
    t.w(cup(5, 3)).w(VT);
    t.assert_cursor(5, 4);
    t.w(FF);
    t.assert_cursor(5, 5);
    t.w(stbm(2, 5)).w(cup(1, 5)).w("x").w(VT).w(FF);
    t.assert_rect(1, 3, 1, 5, &["x", " ", " "]);
}

// ---- IND / NEL / RI ---------------------------------------------------------------------

fn ind_basic() {
    let mut t = Vt::new();
    t.w(cup(5, 3)).w(IND);
    t.assert_cursor(5, 4);
}

fn ind_scrolls() {
    let mut t = Vt::new();
    t.w(cup(2, 23))
        .w("a")
        .w(cup(2, 24))
        .w("b")
        .w(cup(2, 23))
        .w(IND);
    t.assert_cursor(2, 24);
    t.assert_rect(2, 22, 2, 24, &[" ", "a", "b"]);
    t.w(IND);
    t.assert_cursor(2, 24);
    t.assert_rect(2, 22, 2, 24, &["a", "b", " "]);
}

fn ind_scrolls_in_top_bottom_region_starting_above() {
    let mut t = Vt::new();
    t.w(stbm(4, 5)).w(cup(2, 5)).w("x").w(cup(2, 3));
    t.w(IND).w(IND).w(IND);
    t.assert_cursor(2, 5);
    t.assert_rect(2, 4, 2, 5, &["x", " "]);
}

fn ind_scrolls_in_top_bottom_region_starting_within() {
    let mut t = Vt::new();
    t.w(stbm(4, 5)).w(cup(2, 5)).w("x").w(cup(2, 4));
    t.w(IND).w(IND);
    t.assert_cursor(2, 5);
    t.assert_rect(2, 4, 2, 5, &["x", " "]);
}

fn ind_stops_at_bottom_line_when_begun_below_scroll_region() {
    let mut t = Vt::new();
    t.w(stbm(4, 5)).w(cup(1, 6)).w("x");
    for _ in 0..24 {
        t.w(IND);
    }
    assert_eq!(t.cursor().1, 24);
    t.assert_rect(1, 6, 1, 6, &["x"]);
}

fn nel_basic() {
    let mut t = Vt::new();
    t.w(cup(5, 3)).w(NEL);
    t.assert_cursor(1, 4);
}

fn nel_scrolls() {
    let mut t = Vt::new();
    t.w(cup(2, 23))
        .w("a")
        .w(cup(2, 24))
        .w("b")
        .w(cup(2, 23))
        .w(NEL);
    t.assert_cursor(1, 24);
    t.assert_rect(2, 22, 2, 24, &[" ", "a", "b"]);
    t.w(NEL);
    t.assert_cursor(1, 24);
    t.assert_rect(2, 22, 2, 24, &["a", "b", " "]);
}

fn nel_scrolls_in_top_bottom_region() {
    let mut t = Vt::new();
    t.w(stbm(4, 5)).w(cup(2, 5)).w("x").w(cup(2, 3));
    t.w(NEL).w(NEL).w(NEL);
    t.assert_cursor(1, 5);
    t.assert_rect(2, 4, 2, 5, &["x", " "]);
}

fn ri_basic() {
    let mut t = Vt::new();
    t.w(cup(5, 3)).w(RI);
    t.assert_cursor(5, 2);
}

fn ri_scrolls() {
    let mut t = Vt::new();
    t.w(cup(2, 1)).w("a").w(cup(2, 2)).w("b").w(cup(2, 2)).w(RI);
    t.assert_cursor(2, 1);
    t.assert_rect(2, 1, 2, 3, &["a", "b", " "]);
    t.w(RI);
    t.assert_cursor(2, 1);
    t.assert_rect(2, 1, 2, 3, &[" ", "a", "b"]);
}

fn ri_scrolls_in_top_bottom_region_starting_below() {
    let mut t = Vt::new();
    t.w(stbm(4, 5)).w(cup(2, 4)).w("x").w(cup(2, 6));
    t.w(RI).w(RI).w(RI);
    t.assert_cursor(2, 4);
    t.assert_rect(2, 4, 2, 5, &[" ", "x"]);
}

fn ri_scrolls_in_top_bottom_region_starting_within() {
    let mut t = Vt::new();
    t.w(stbm(4, 5)).w(cup(2, 4)).w("x").w(cup(2, 5));
    t.w(RI).w(RI);
    t.assert_cursor(2, 4);
    t.assert_rect(2, 4, 2, 5, &[" ", "x"]);
}

fn ri_stops_at_top_line_when_begun_above_scroll_region() {
    let mut t = Vt::new();
    t.w(stbm(4, 5)).w(cup(1, 3)).w("x");
    for _ in 0..24 {
        t.w(RI);
    }
    assert_eq!(t.cursor().1, 1);
    t.assert_rect(1, 3, 1, 3, &["x"]);
}

/// esctest IND_8bit / NEL_8bit / RI_8bit send C1 controls. xterm executes C1 code points
/// received as UTF-8; lb_term ignores them (policy): nothing moves, nothing is printed.
fn c1_controls_in_utf8_are_ignored() {
    let mut t = Vt::new();
    t.w(cup(5, 3)).w("\u{84}\u{85}\u{8d}\u{9b}2J");
    t.assert_cursor(7, 3);
    t.assert_rect(5, 3, 6, 3, &["2J"]);
}

// ---- DECSC / DECRC / SCOSC / SCORC ------------------------------------------------------

fn decsc_save_restore_cursor_basic() {
    let mut t = Vt::new();
    t.w(cup(5, 6)).w(DECSC).w(cup(1, 1)).w(DECRC);
    t.assert_cursor(5, 6);
}

fn decsc_move_to_home_when_not_saved() {
    let mut t = Vt::new();
    t.w(cup(5, 6)).w(DECRC);
    t.assert_cursor(1, 1);
}

/// DECRC restores the origin mode saved by DECSC (off here), so CUP 1;1 is the screen corner.
fn decsc_resets_origin_mode() {
    let mut t = Vt::new();
    t.w(cup(5, 6))
        .w(DECSC)
        .w(stbm(5, 7))
        .w(decset(DECOM))
        .w(DECRC);
    t.w(cup(1, 1)).w("X");
    t.w(STBM_RESET).w(decreset(DECOM));
    t.assert_rect(1, 1, 1, 1, &["X"]);
}

fn decsc_saves_attributes() {
    let mut t = Vt::new();
    t.w(sgr("1;31")).w(DECSC).w(sgr("0")).w(DECRC).w("a");
    let c = t.cell(1, 1);
    assert!(c.flags.contains(lb_term::CellFlags::BOLD));
    assert_eq!(c.fg, lb_term::Color::Indexed(1));
}

fn decsc_saves_charsets() {
    let mut t = Vt::new();
    t.w("\x1b(0").w(DECSC).w("\x1b(B").w(DECRC).w("q");
    t.assert_rect(1, 1, 1, 1, &["─"]);
}

/// xterm keeps separate saved cursors for the main and alternate screens (mode 1049 here;
/// esctest uses 47, see modes.rs).
fn decsc_alt_vs_main() {
    let mut t = Vt::new();
    t.w(cup(2, 3)).w(DECSC).w(decset(1049));
    t.w(cup(6, 7)).w(DECSC).w(decreset(1049)).w(DECRC);
    t.assert_cursor(2, 3);
    t.w(decset(1049)).w(DECRC);
    t.assert_cursor(6, 7);
}

fn decsc_insert_not_affected() {
    let mut t = Vt::new();
    t.w(sm(IRM)).w(DECSC).w(rm(IRM)).w(DECRC);
    t.w(cup(1, 1)).w("a").w(cup(1, 1)).w("b");
    t.assert_rect(1, 1, 2, 1, &["b "]);
}

/// DEC STD 070: DECSC/DECRC save and restore the last-column (pending wrap) flag.
fn decsc_saves_pending_wrap() {
    let mut t = Vt::new();
    t.w(cup(80, 1)).w("a");
    assert!(t.pending_wrap());
    t.w(DECSC).w(cup(1, 5)).w(DECRC);
    assert!(t.pending_wrap(), "wrap flag restored\n{}", t.dump());
    t.w("b");
    t.assert_rect(1, 2, 1, 2, &["b"]);
}

fn scosc_save_restore_cursor_basic() {
    let mut t = Vt::new();
    t.w(cup(5, 6)).w(SCOSC).w(cup(1, 1)).w(SCORC);
    t.assert_cursor(5, 6);
}
