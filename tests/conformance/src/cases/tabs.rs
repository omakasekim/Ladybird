//! Tabs: HT, HTS, TBC, CHT, CBT, DECST8C (esctest cht, cbt, hts, tbc), plus the default stops,
//! the last-column rules and what happens to the stops when the screen is resized.
//!
//! esctest's CHT/CBT cases inside left/right margins are covered by the DECSLRM "not
//! supported" cases in `margins.rs`.

use crate::case;
use crate::esc::*;
use crate::suite::{Case, Expect::*};
use crate::vt::Vt;

pub fn cases() -> Vec<Case> {
    vec![
        // HT
        case!(Tabs, Pass, ht_default_stops_every_8),
        case!(Tabs, Pass, ht_stops_at_last_column),
        case!(Tabs, Pass, ht_with_pending_wrap_stays_in_last_column),
        case!(Tabs, Pass, ht_does_not_erase_text),
        case!(Tabs, Pass, ht_does_not_print_in_skipped_cells),
        case!(Tabs, Pass, ht_after_wide_char),
        case!(Tabs, Pass, ht_ignores_scroll_region),
        // CHT
        case!(Tabs, Pass, cht_one_tab_stop_by_default),
        case!(Tabs, Pass, cht_explicit_parameter),
        case!(Tabs, Pass, cht_zero_param_is_one),
        case!(Tabs, Pass, cht_stops_at_right_edge),
        case!(Tabs, Pass, cht_does_not_wrap),
        case!(Tabs, Pass, cht_with_no_stops_goes_to_last_column),
        case!(Tabs, Pass, cht_honours_custom_stops),
        case!(Tabs, Pass, cht_does_not_change_row),
        // CBT
        case!(Tabs, Pass, cbt_one_tab_stop_by_default),
        case!(Tabs, Pass, cbt_explicit_parameter),
        case!(Tabs, Pass, cbt_zero_param_is_one),
        case!(Tabs, Pass, cbt_stops_at_left_edge),
        case!(Tabs, Pass, cbt_from_between_stops),
        case!(Tabs, Pass, cbt_at_column_1_stays),
        case!(Tabs, Pass, cbt_with_no_stops_goes_to_column_1),
        case!(Tabs, Pass, cbt_from_last_column),
        case!(Tabs, Pass, cbt_honours_custom_stops),
        case!(Tabs, Pass, cbt_with_pending_wrap),
        // HTS
        case!(Tabs, Pass, hts_basic),
        case!(Tabs, Pass, hts_multiple_stops),
        case!(Tabs, Pass, hts_at_existing_stop_is_harmless),
        case!(Tabs, Pass, hts_does_not_move_cursor),
        case!(Tabs, Pass, hts_is_per_column_not_per_line),
        // TBC
        case!(Tabs, Pass, tbc_default),
        case!(Tabs, Pass, tbc_0),
        case!(Tabs, Pass, tbc_3),
        case!(Tabs, Pass, tbc_no_op),
        case!(Tabs, Pass, tbc_unknown_param_is_ignored),
        case!(Tabs, Pass, tbc_3_then_ht_goes_to_last_column),
        case!(Tabs, Pass, tbc_does_not_move_cursor),
        // Reset and screens
        case!(Tabs, Pass, decst8c_resets_stops_every_8),
        case!(Tabs, Pass, ris_resets_tab_stops),
        case!(Tabs, Pass, tab_stops_shared_with_alt_screen),
        case!(Tabs, Pass, tab_stops_not_saved_by_decsc),
        // Resize
        case!(Tabs, Pass, resize_keeps_custom_stop),
        case!(Tabs, Pass, resize_wider_has_default_stops_in_new_columns),
        case!(
            Tabs,
            KnownFail(
                "alacritty TabStops::resize gives every new column the default every-8 stops, even after TBC 3; xterm keeps one fixed tab-stop table, so cleared stops stay cleared"
            ),
            resize_wider_after_tbc_3_has_no_new_stops
        ),
        case!(
            Tabs,
            KnownFail(
                "alacritty TabStops::resize truncates the table when narrowing and refills it with defaults when widening, so a custom stop beyond the narrow width is lost; xterm keeps it"
            ),
            resize_narrow_then_wide_keeps_custom_stop
        ),
    ]
}

/// HT `n` times from the current position, returning the column after each.
fn tab_cols(t: &mut Vt, n: usize) -> Vec<usize> {
    (0..n).map(|_| t.w(HT).cursor().0).collect()
}

// ---- HT ---------------------------------------------------------------------------------

fn ht_default_stops_every_8() {
    let mut t = Vt::new();
    let got = tab_cols(&mut t, 11);
    assert_eq!(got, [9, 17, 25, 33, 41, 49, 57, 65, 73, 80, 80]);
    t.assert_cursor(80, 1);
}

fn ht_stops_at_last_column() {
    let mut t = Vt::new();
    t.w(cup(78, 3)).w(HT);
    t.assert_cursor(80, 3);
    t.w(HT);
    t.assert_cursor(80, 3);
}

fn ht_with_pending_wrap_stays_in_last_column() {
    let mut t = Vt::new();
    t.w("x".repeat(80));
    assert!(t.pending_wrap());
    t.w(HT);
    t.assert_cursor(80, 1);
    t.assert_rect(1, 2, 2, 2, &["  "]);
}

fn ht_does_not_erase_text() {
    let mut t = Vt::new();
    t.w("abcdefghijk").w(CR).w(HT);
    t.assert_cursor(9, 1);
    t.assert_rect(1, 1, 11, 1, &["abcdefghijk"]);
    t.w("X");
    t.assert_rect(1, 1, 11, 1, &["abcdefghXjk"]);
}

fn ht_does_not_print_in_skipped_cells() {
    let mut t = Vt::new();
    t.w("ab").w(HT).w("c");
    t.assert_rect(9, 1, 9, 1, &["c"]);
    let row: String = (3..=8).map(|x| t.ch(x, 1)).collect();
    assert!(
        row.chars().all(|c| c == ' ' || c == '\t'),
        "cells skipped by HT hold {row:?}"
    );
}

fn ht_after_wide_char() {
    let mut t = Vt::new();
    t.w("あ").w(HT);
    t.assert_cursor(9, 1);
}

fn ht_ignores_scroll_region() {
    let mut t = Vt::new();
    t.w(stbm(5, 10)).w(cup(3, 2)).w(HT);
    t.assert_cursor(9, 2);
    t.w(decset(DECOM)).w(cup(3, 1)).w(HT);
    assert_eq!(t.cursor(), (9, 5));
    assert_eq!(t.cpr(), (9, 1));
}

// ---- CHT --------------------------------------------------------------------------------

fn cht_one_tab_stop_by_default() {
    let mut t = Vt::new();
    t.w("\x1b[I");
    t.assert_cursor(9, 1);
}

fn cht_explicit_parameter() {
    let mut t = Vt::new();
    t.w(cht(2));
    t.assert_cursor(17, 1);
}

fn cht_zero_param_is_one() {
    let mut t = Vt::new();
    t.w(cht(0));
    t.assert_cursor(9, 1);
}

fn cht_stops_at_right_edge() {
    let mut t = Vt::new();
    t.w(cup(5, 4)).w(cht(99));
    t.assert_cursor(80, 4);
}

fn cht_does_not_wrap() {
    let mut t = Vt::new();
    t.w(cup(80, 1)).w(cht(3));
    t.assert_cursor(80, 1);
    t.w(cup(80, 2)).w("y");
    assert!(t.pending_wrap());
    t.w(cht(1));
    assert_eq!(
        t.cursor(),
        (80, 2),
        "CHT with wrap pending stays\n{}",
        t.dump()
    );
}

fn cht_with_no_stops_goes_to_last_column() {
    let mut t = Vt::new();
    t.w(tbc(3)).w(cup(4, 1)).w(cht(1));
    t.assert_cursor(80, 1);
}

fn cht_honours_custom_stops() {
    let mut t = Vt::new();
    t.w(tbc(3));
    for x in [5, 11, 30] {
        t.w(cup(x, 1)).w(HTS);
    }
    t.w(cup(1, 1)).w(cht(2));
    t.assert_cursor(11, 1);
    t.w(cht(1));
    t.assert_cursor(30, 1);
}

fn cht_does_not_change_row() {
    let mut t = Vt::new();
    t.w(cup(70, 24)).w(cht(5));
    t.assert_cursor(80, 24);
    t.assert_screen(&[]);
}

// ---- CBT --------------------------------------------------------------------------------

fn cbt_one_tab_stop_by_default() {
    let mut t = Vt::new();
    t.w(cup(17, 1)).w("\x1b[Z");
    t.assert_cursor(9, 1);
}

fn cbt_explicit_parameter() {
    let mut t = Vt::new();
    t.w(cup(25, 1)).w(cbt(2));
    t.assert_cursor(9, 1);
}

fn cbt_zero_param_is_one() {
    let mut t = Vt::new();
    t.w(cup(17, 1)).w(cbt(0));
    t.assert_cursor(9, 1);
}

fn cbt_stops_at_left_edge() {
    let mut t = Vt::new();
    t.w(cup(25, 2)).w(cbt(5));
    t.assert_cursor(1, 2);
}

fn cbt_from_between_stops() {
    let mut t = Vt::new();
    t.w(cup(12, 3)).w(cbt(1));
    t.assert_cursor(9, 3);
}

fn cbt_at_column_1_stays() {
    let mut t = Vt::new();
    t.w(cup(1, 5)).w(cbt(1));
    t.assert_cursor(1, 5);
}

fn cbt_with_no_stops_goes_to_column_1() {
    let mut t = Vt::new();
    t.w(tbc(3)).w(cup(40, 1)).w(cbt(1));
    t.assert_cursor(1, 1);
}

fn cbt_from_last_column() {
    let mut t = Vt::new();
    t.w(cup(80, 1)).w(cbt(1));
    t.assert_cursor(73, 1);
}

fn cbt_honours_custom_stops() {
    let mut t = Vt::new();
    t.w(tbc(3));
    for x in [5, 11, 30] {
        t.w(cup(x, 1)).w(HTS);
    }
    t.w(cup(40, 1)).w(cbt(2));
    t.assert_cursor(11, 1);
}

/// With wrap pending the cursor is in the last column; CBT goes back from there.
fn cbt_with_pending_wrap() {
    let mut t = Vt::new();
    t.w("x".repeat(80));
    assert!(t.pending_wrap());
    t.w(cbt(1));
    t.assert_cursor(73, 1);
    t.w("Y");
    t.assert_rect(73, 1, 74, 1, &["Yx"]);
}

// ---- HTS --------------------------------------------------------------------------------

fn hts_basic() {
    let mut t = Vt::new();
    t.w(tbc(3)).w(cup(20, 1)).w(HTS).w(cup(1, 1)).w(HT);
    t.assert_cursor(20, 1);
}

fn hts_multiple_stops() {
    let mut t = Vt::new();
    t.w(tbc(3));
    for x in [3, 7, 50] {
        t.w(cup(x, 1)).w(HTS);
    }
    t.w(cup(1, 1));
    assert_eq!(tab_cols(&mut t, 4), [3, 7, 50, 80]);
}

fn hts_at_existing_stop_is_harmless() {
    let mut t = Vt::new();
    t.w(cup(9, 1)).w(HTS).w(HTS).w(cup(1, 1));
    assert_eq!(tab_cols(&mut t, 2), [9, 17]);
}

fn hts_does_not_move_cursor() {
    let mut t = Vt::new();
    t.w(cup(20, 4)).w(HTS);
    t.assert_cursor(20, 4);
}

/// Tab stops belong to columns, not to the line they were set on.
fn hts_is_per_column_not_per_line() {
    let mut t = Vt::new();
    t.w(tbc(3)).w(cup(13, 1)).w(HTS).w(cup(1, 10)).w(HT);
    t.assert_cursor(13, 10);
}

// ---- TBC --------------------------------------------------------------------------------

fn tbc_default() {
    let mut t = Vt::new();
    t.w(HT);
    t.assert_cursor(9, 1);
    t.w("\x1b[g").w(cup(1, 1)).w(HT);
    t.assert_cursor(17, 1);
}

fn tbc_0() {
    let mut t = Vt::new();
    t.w(HT);
    t.assert_cursor(9, 1);
    t.w(tbc(0)).w(cup(1, 1)).w(HT);
    t.assert_cursor(17, 1);
}

fn tbc_3() {
    let mut t = Vt::new();
    t.w(tbc(3)).w(cup(30, 1)).w(HTS).w(cup(1, 1)).w(HT);
    t.assert_cursor(30, 1);
}

fn tbc_no_op() {
    let mut t = Vt::new();
    t.w(cup(10, 1)).w(tbc(0)).w(cup(1, 1));
    assert_eq!(tab_cols(&mut t, 2), [9, 17]);
}

fn tbc_unknown_param_is_ignored() {
    let mut t = Vt::new();
    t.w(cup(9, 1)).w(tbc(5)).w(tbc(1)).w(cup(1, 1));
    assert_eq!(tab_cols(&mut t, 2), [9, 17]);
}

fn tbc_3_then_ht_goes_to_last_column() {
    let mut t = Vt::new();
    t.w(tbc(3)).w(HT);
    t.assert_cursor(80, 1);
}

fn tbc_does_not_move_cursor() {
    let mut t = Vt::new();
    t.w(cup(17, 6)).w(tbc(0));
    t.assert_cursor(17, 6);
    t.w(tbc(3));
    t.assert_cursor(17, 6);
}

// ---- reset and screens ------------------------------------------------------------------

/// DECST8C (`CSI ? 5 W`) restores a stop every 8 columns.
fn decst8c_resets_stops_every_8() {
    let mut t = Vt::new();
    t.w(tbc(3)).w(cup(30, 1)).w(HTS).w("\x1b[?5W").w(cup(1, 1));
    assert_eq!(tab_cols(&mut t, 4), [9, 17, 25, 33]);
}

fn ris_resets_tab_stops() {
    let mut t = Vt::new();
    t.w(tbc(3)).w(cup(30, 1)).w(HTS).w(RIS).w(HT);
    t.assert_cursor(9, 1);
}

fn tab_stops_shared_with_alt_screen() {
    let mut t = Vt::new();
    t.w(tbc(3)).w(cup(20, 1)).w(HTS);
    t.w(decset(1049)).w(cup(1, 1)).w(HT);
    t.assert_cursor(20, 1);
    t.w(cup(33, 1)).w(HTS).w(decreset(1049)).w(cup(21, 1)).w(HT);
    t.assert_cursor(33, 1);
}

fn tab_stops_not_saved_by_decsc() {
    let mut t = Vt::new();
    t.w(DECSC).w(tbc(3)).w(DECRC).w(cup(1, 1)).w(HT);
    t.assert_cursor(80, 1);
}

// ---- resize -----------------------------------------------------------------------------

fn resize_keeps_custom_stop() {
    let mut t = Vt::new();
    t.w(tbc(3)).w(cup(20, 1)).w(HTS);
    t.t.resize(100, 24);
    t.w(cup(1, 1)).w(HT);
    t.assert_cursor(20, 1);
    t.t.resize(60, 24);
    t.w(cup(1, 1)).w(HT);
    t.assert_cursor(20, 1);
}

fn resize_wider_has_default_stops_in_new_columns() {
    let mut t = Vt::sized(40, 24);
    t.t.resize(100, 24);
    t.w(cup(38, 1));
    assert_eq!(tab_cols(&mut t, 3), [41, 49, 57]);
}

fn resize_wider_after_tbc_3_has_no_new_stops() {
    let mut t = Vt::sized(40, 24);
    t.w(tbc(3));
    t.t.resize(100, 24);
    t.w(cup(1, 1)).w(HT);
    t.assert_cursor(100, 1);
}

fn resize_narrow_then_wide_keeps_custom_stop() {
    let mut t = Vt::new();
    t.w(tbc(3)).w(cup(60, 1)).w(HTS);
    t.t.resize(40, 24);
    t.t.resize(80, 24);
    t.w(cup(1, 1)).w(HT);
    t.assert_cursor(60, 1);
}
