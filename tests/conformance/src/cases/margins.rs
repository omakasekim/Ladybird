//! Margins and scrolling: DECSTBM, SU, SD, origin mode (DECOM) and scrolling inside the margins
//! with text checks (esctest decstbm, su, sd). Left/right margins (DECLRMM, mode 69, and
//! DECSLRM) are not supported: the cases at the end check xterm's fallback with DECLRMM off,
//! where `CSI Pl ; Pr s` is SCOSC. esctest variants that only test left/right margins are
//! covered by those cases.

use crate::case;
use crate::esc::*;
use crate::suite::{Case, Expect::*};
use crate::vt::Vt;

pub fn cases() -> Vec<Case> {
    vec![
        // DECSTBM
        case!(Margins, Pass, decstbm_scrolls_on_newline),
        case!(Margins, Pass, decstbm_newline_below_region),
        case!(Margins, Pass, decstbm_moves_cursor_to_origin),
        case!(
            Margins,
            Pass,
            decstbm_moves_cursor_to_top_margin_in_origin_mode
        ),
        case!(Margins, Pass, decstbm_top_below_bottom),
        case!(Margins, Pass, decstbm_top_greater_than_bottom_is_ignored),
        case!(Margins, Pass, decstbm_max_size_of_region_is_page_size),
        case!(Margins, Pass, decstbm_top_of_zero_is_top_of_screen),
        case!(Margins, Pass, decstbm_bottom_of_zero_is_bottom_of_screen),
        case!(Margins, Pass, decstbm_default_restores),
        case!(
            Margins,
            Pass,
            decstbm_cursor_below_region_at_bottom_tries_to_scroll
        ),
        case!(Margins, Pass, decstbm_only_top_param),
        case!(Margins, Pass, decstbm_ri_at_top_margin_scrolls_region_down),
        case!(
            Margins,
            Pass,
            decstbm_ind_at_bottom_margin_scrolls_region_up
        ),
        case!(Margins, Pass, decstbm_nel_at_bottom_margin),
        case!(
            Margins,
            Pass,
            decstbm_autowrap_at_bottom_margin_scrolls_region
        ),
        case!(Margins, Pass, decstbm_scrolling_keeps_text_outside_region),
        case!(
            Margins,
            Pass,
            decstbm_region_not_at_top_does_not_feed_scrollback
        ),
        case!(Margins, Pass, decstbm_full_screen_scroll_feeds_scrollback),
        case!(Margins, Pass, decstbm_lf_many_lines_in_region),
        case!(Margins, Pass, decstbm_ri_many_lines_in_region),
        case!(Margins, Pass, decstr_resets_margins),
        case!(Margins, Pass, ris_resets_margins),
        // SU
        case!(Margins, Pass, su_default_param),
        case!(Margins, Pass, su_explicit_param),
        case!(Margins, Pass, su_zero_param_is_one),
        case!(Margins, Pass, su_can_clear_screen),
        case!(Margins, Pass, su_respects_top_bottom_scroll_region),
        case!(Margins, Pass, su_outside_top_bottom_scroll_region),
        case!(Margins, Pass, su_more_than_region),
        case!(Margins, Pass, su_does_not_move_cursor),
        case!(Margins, Pass, su_in_origin_mode),
        // SD
        case!(Margins, Pass, sd_default_param),
        case!(Margins, Pass, sd_explicit_param),
        case!(Margins, Pass, sd_zero_param_is_one),
        case!(Margins, Pass, sd_can_clear_screen),
        case!(Margins, Pass, sd_respects_top_bottom_scroll_region),
        case!(Margins, Pass, sd_outside_top_bottom_scroll_region),
        case!(Margins, Pass, sd_more_than_region),
        case!(Margins, Pass, sd_does_not_move_cursor),
        case!(Margins, Pass, sd_does_not_pull_back_scrollback),
        // DECOM
        case!(Margins, Pass, decom_set_moves_cursor_to_top_margin),
        case!(Margins, Pass, decom_reset_moves_cursor_home),
        case!(Margins, Pass, decom_cpr_is_relative_to_top_margin),
        case!(Margins, Pass, decom_cup_is_relative_and_clamped),
        case!(Margins, Pass, decom_cuu_stops_at_top_margin),
        case!(Margins, Pass, decom_cud_stops_at_bottom_margin),
        case!(Margins, Pass, decom_vpa_is_clamped_to_region),
        case!(Margins, Pass, decom_text_lands_in_region),
        case!(Margins, Pass, decom_lf_at_bottom_margin_scrolls_region),
        case!(Margins, Pass, decom_ri_at_top_margin_scrolls_region),
        case!(Margins, Pass, decom_without_region_is_absolute),
        case!(Margins, Pass, decom_decstbm_homes_to_new_top_margin),
        case!(Margins, Pass, decom_decrqm),
        case!(Margins, Pass, decom_ed_ignores_region),
        // DECLRMM / DECSLRM: not supported.
        case!(
            Margins,
            Unsupported(
                "left/right margins (DECLRMM, mode 69) are not implemented: DECRQM ?69 answers 0 (not recognized)"
            ),
            declrmm_decrqm_not_recognized
        ),
        case!(
            Margins,
            Unsupported(
                "left/right margins (DECLRMM, mode 69) are not implemented: CSI ? 69 h is ignored"
            ),
            declrmm_set_has_no_effect
        ),
        case!(
            Margins,
            Unsupported(
                "DECSLRM is not implemented: with DECLRMM off, CSI Pl ; Pr s is SCOSC as in xterm"
            ),
            decslrm_acts_as_scosc
        ),
        case!(
            Margins,
            Unsupported(
                "DECSLRM is not implemented: even after CSI ? 69 h, CSI Pl ; Pr s saves the cursor and sets no margins"
            ),
            decslrm_after_declrmm_is_still_scosc
        ),
        case!(
            Margins,
            Unsupported(
                "left/right margins are not implemented: after CSI ? 69 h and CSI 2;4 s, DCH/ICH/IL/DL/SU still act on full lines"
            ),
            decslrm_does_not_limit_editing
        ),
        case!(
            Margins,
            Unsupported(
                "left/right margins are not implemented: text written after CSI ? 69 h and CSI 5;10 s wraps at the screen edge"
            ),
            decslrm_does_not_limit_wrapping
        ),
    ]
}

// ---- helpers ----------------------------------------------------------------------------

const FIVE: [&str; 5] = ["abcde", "fghij", "klmno", "pqrst", "uvwxy"];

/// Rows 1-5 `abcde` .. `uvwxy`; cursor on the `h` (3, 2).
fn prep_five(t: &mut Vt) {
    for (i, l) in FIVE.iter().enumerate() {
        t.w(cup(1, i as u32 + 1)).w(l);
    }
    t.w(cup(3, 2));
}

/// Every row `y` holds `%04d` of `y`.
fn prep_numbered(t: &mut Vt) {
    for y in 1..=t.rows() {
        t.w(cup(1, y as u32)).w(format!("{y:04}"));
    }
}

fn col4(t: &Vt, y1: usize, y2: usize) -> Vec<String> {
    t.rect(1, y1, 4, y2)
}

fn nums(range: impl Iterator<Item = usize>) -> Vec<String> {
    range.map(|y| format!("{y:04}")).collect()
}

// ---- DECSTBM ----------------------------------------------------------------------------

fn decstbm_scrolls_on_newline() {
    let mut t = Vt::new();
    t.w(stbm(2, 3)).w(cup(1, 2)).w("1\r\n2");
    t.assert_rect(1, 2, 1, 3, &["1", "2"]);
    t.w("\r\n");
    t.assert_rect(1, 2, 1, 3, &["2", " "]);
    assert_eq!(t.cursor().1, 3);
}

fn decstbm_newline_below_region() {
    let mut t = Vt::new();
    t.w(stbm(2, 3))
        .w(cup(1, 2))
        .w("1\r\n2")
        .w(cup(1, 4))
        .w("\r\n");
    t.assert_rect(1, 2, 1, 3, &["1", "2"]);
    t.assert_cursor(1, 5);
}

fn decstbm_moves_cursor_to_origin() {
    let mut t = Vt::new();
    t.w(cup(3, 2)).w(stbm(2, 3));
    t.assert_cursor(1, 1);
}

fn decstbm_moves_cursor_to_top_margin_in_origin_mode() {
    let mut t = Vt::new();
    t.w(decset(DECOM)).w(cup(5, 5)).w(stbm(4, 10));
    assert_eq!(t.cursor(), (1, 4));
    assert_eq!(t.cpr(), (1, 1));
}

/// A region of one line is invalid and ignored: the whole screen scrolls.
fn decstbm_top_below_bottom() {
    let mut t = Vt::new();
    t.w(stbm(3, 3));
    for i in 0..24 {
        t.w(format!("{i:04}"));
        if i != 23 {
            t.w("\r\n");
        }
    }
    let want: Vec<String> = (0..24).map(|i| format!("{i:04}")).collect();
    assert_eq!(col4(&t, 1, 24), want, "\n{}", t.dump());
    t.w(cup(1, 24)).w(LF);
    let mut want: Vec<String> = (1..24).map(|i| format!("{i:04}")).collect();
    want.push("    ".to_owned());
    assert_eq!(col4(&t, 1, 24), want, "\n{}", t.dump());
}

/// Top > bottom is ignored; the previous region stays in force.
fn decstbm_top_greater_than_bottom_is_ignored() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(stbm(5, 2)).w(cup(1, 4)).w(LF);
    t.w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "klmno", "pqrst", "     ", "uvwxy"]);
}

fn decstbm_max_size_of_region_is_page_size() {
    let mut t = Vt::new();
    t.w(cup(1, 2)).w("x").w(stbm(1, 34)).w(cup(1, 24)).w("\r\n");
    t.assert_rect(1, 1, 1, 2, &["x", " "]);
    assert_eq!(t.cursor().1, 24);
}

fn decstbm_top_of_zero_is_top_of_screen() {
    let mut t = Vt::new();
    t.w(stbm(0, 3)).w(cup(1, 2)).w("1\r\n2\r\n3\r\n4");
    t.assert_rect(1, 1, 1, 3, &["2", "3", "4"]);
}

fn decstbm_bottom_of_zero_is_bottom_of_screen() {
    let mut t = Vt::new();
    t.w(cup(1, 3)).w("x").w(stbm(2, 0)).w(cup(1, 24)).w("\r\n");
    t.assert_rect(1, 2, 1, 3, &["x", " "]);
    assert_eq!(t.cursor().1, 24);
}

fn decstbm_default_restores() {
    let mut t = Vt::new();
    t.w(stbm(2, 3)).w(cup(1, 2)).w("1\r\n2");
    t.assert_rect(1, 2, 1, 3, &["1", "2"]);
    let (x, y) = t.cpr();
    t.w(STBM_RESET).w(cup(x as u32, y as u32)).w("\r\n");
    t.assert_rect(1, 2, 1, 3, &["1", "2"]);
    assert_eq!(t.cursor().1, 4);
}

fn decstbm_cursor_below_region_at_bottom_tries_to_scroll() {
    let mut t = Vt::new();
    t.w(stbm(2, 3)).w(cup(1, 2)).w("1\r\n2");
    t.w(cup(1, 24)).w("3\r\n");
    t.assert_rect(1, 2, 1, 3, &["1", "2"]);
    t.assert_rect(1, 24, 1, 24, &["3"]);
    assert_eq!(t.cursor().1, 24);
}

fn decstbm_only_top_param() {
    let mut t = Vt::new();
    prep_numbered(&mut t);
    t.w("\x1b[20r").w(cup(1, 24)).w(LF);
    let mut want = nums(1..=19);
    want.extend(nums(21..=24));
    want.push("    ".to_owned());
    assert_eq!(col4(&t, 1, 24), want, "\n{}", t.dump());
}

fn decstbm_ri_at_top_margin_scrolls_region_down() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(cup(3, 2)).w(RI).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "     ", "fghij", "klmno", "uvwxy"]);
}

fn decstbm_ind_at_bottom_margin_scrolls_region_up() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(cup(3, 4)).w(IND);
    assert_eq!(t.cursor(), (3, 4));
    t.w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "klmno", "pqrst", "     ", "uvwxy"]);
}

fn decstbm_nel_at_bottom_margin() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(cup(3, 4)).w(NEL);
    t.assert_cursor(1, 4);
    t.w("Z").w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "klmno", "pqrst", "Z    ", "uvwxy"]);
}

fn decstbm_autowrap_at_bottom_margin_scrolls_region() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(cup(78, 4)).w("ABCDE").w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "klmno", "pqrst", "DE   ", "uvwxy"]);
    t.assert_rect(78, 3, 80, 3, &["ABC"]);
}

fn decstbm_scrolling_keeps_text_outside_region() {
    let mut t = Vt::new();
    prep_numbered(&mut t);
    t.w(stbm(5, 20)).w(cup(1, 20));
    for _ in 0..3 {
        t.w(LF);
    }
    t.w(STBM_RESET);
    let mut want = nums(1..=4);
    want.extend(nums(8..=20));
    want.extend(["    ".to_owned(), "    ".to_owned(), "    ".to_owned()]);
    want.extend(nums(21..=24));
    assert_eq!(col4(&t, 1, 24), want, "\n{}", t.dump());
}

fn decstbm_region_not_at_top_does_not_feed_scrollback() {
    let mut t = Vt::new();
    prep_numbered(&mut t);
    t.w(stbm(2, 24)).w(cup(1, 24));
    for _ in 0..10 {
        t.w(LF);
    }
    assert_eq!(
        t.t.history_size(),
        0,
        "lines scrolled out of 2..24 are dropped"
    );
    t.assert_rect(1, 1, 4, 2, &["0001", "0012"]);
}

fn decstbm_full_screen_scroll_feeds_scrollback() {
    let mut t = Vt::new();
    prep_numbered(&mut t);
    t.w(cup(1, 24));
    for _ in 0..3 {
        t.w(LF);
    }
    assert_eq!(t.t.history_size(), 3);
    t.assert_rect(1, 1, 4, 1, &["0004"]);
}

fn decstbm_lf_many_lines_in_region() {
    let mut t = Vt::new();
    prep_numbered(&mut t);
    t.w(stbm(3, 6)).w(cup(1, 3));
    for _ in 0..10 {
        t.w(LF);
    }
    t.w(STBM_RESET);
    let mut want = nums(1..=2);
    want.extend([
        "    ".to_owned(),
        "    ".to_owned(),
        "    ".to_owned(),
        "    ".to_owned(),
    ]);
    want.extend(nums(7..=8));
    assert_eq!(col4(&t, 1, 8), want, "\n{}", t.dump());
}

fn decstbm_ri_many_lines_in_region() {
    let mut t = Vt::new();
    prep_numbered(&mut t);
    t.w(stbm(3, 6)).w(cup(1, 6));
    for _ in 0..5 {
        t.w(RI);
    }
    assert_eq!(t.cursor(), (1, 3));
    t.w(STBM_RESET);
    let mut want = nums(1..=2);
    want.extend(["    ".to_owned(), "    ".to_owned()]);
    want.extend(nums(3..=4));
    want.extend(nums(7..=7));
    assert_eq!(col4(&t, 1, 7), want, "\n{}", t.dump());
}

fn decstr_resets_margins() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 3)).w(DECSTR).w(cup(1, 3)).w(LF).w(LF);
    assert_eq!(t.cursor(), (1, 5), "margins gone after DECSTR");
    t.assert_rect(1, 1, 5, 3, &["abcde", "fghij", "klmno"]);
}

fn ris_resets_margins() {
    let mut t = Vt::new();
    t.w(stbm(2, 3)).w(RIS).w(cup(1, 3)).w(LF);
    t.assert_cursor(1, 4);
}

// ---- SU ---------------------------------------------------------------------------------

fn su_default_param() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w("\x1b[S");
    t.assert_rect(1, 1, 5, 5, &["fghij", "klmno", "pqrst", "uvwxy", "     "]);
}

fn su_explicit_param() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(su(2));
    t.assert_rect(1, 1, 5, 5, &["klmno", "pqrst", "uvwxy", "     ", "     "]);
}

fn su_zero_param_is_one() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(su(0));
    t.assert_rect(1, 1, 5, 2, &["fghij", "klmno"]);
}

fn su_can_clear_screen() {
    let mut t = Vt::new();
    prep_numbered(&mut t);
    t.w(su(24));
    assert_eq!(col4(&t, 1, 24), vec!["    ".to_owned(); 24]);
}

fn su_respects_top_bottom_scroll_region() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(cup(3, 2)).w(su(2)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "pqrst", "     ", "     ", "uvwxy"]);
}

fn su_outside_top_bottom_scroll_region() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(cup(1, 1)).w(su(2)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "pqrst", "     ", "     ", "uvwxy"]);
}

fn su_more_than_region() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(su(99)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "     ", "     ", "     ", "uvwxy"]);
}

fn su_does_not_move_cursor() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(su(2));
    t.assert_cursor(3, 2);
    t.w(stbm(2, 4)).w(cup(4, 3)).w(su(1));
    t.assert_cursor(4, 3);
}

fn su_in_origin_mode() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(decset(DECOM)).w(su(1));
    assert_eq!(t.cpr(), (1, 1));
    t.w(decreset(DECOM)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "klmno", "pqrst", "     ", "uvwxy"]);
}

// ---- SD ---------------------------------------------------------------------------------

fn sd_default_param() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w("\x1b[T");
    t.assert_rect(1, 1, 5, 5, &["     ", "abcde", "fghij", "klmno", "pqrst"]);
}

fn sd_explicit_param() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(sd(2));
    t.assert_rect(1, 1, 5, 5, &["     ", "     ", "abcde", "fghij", "klmno"]);
}

fn sd_zero_param_is_one() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(sd(0));
    t.assert_rect(1, 1, 5, 2, &["     ", "abcde"]);
}

fn sd_can_clear_screen() {
    let mut t = Vt::new();
    prep_numbered(&mut t);
    t.w(sd(24));
    assert_eq!(col4(&t, 1, 24), vec!["    ".to_owned(); 24]);
}

fn sd_respects_top_bottom_scroll_region() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(cup(3, 2)).w(sd(2)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "     ", "     ", "fghij", "uvwxy"]);
}

fn sd_outside_top_bottom_scroll_region() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(cup(1, 1)).w(sd(2)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "     ", "     ", "fghij", "uvwxy"]);
}

fn sd_more_than_region() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(sd(99)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "     ", "     ", "     ", "uvwxy"]);
}

fn sd_does_not_move_cursor() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(sd(2));
    t.assert_cursor(3, 2);
}

fn sd_does_not_pull_back_scrollback() {
    let mut t = Vt::new();
    prep_numbered(&mut t);
    t.w(cup(1, 24)).w("\n\n\n");
    let hist = t.t.history_size();
    assert!(hist >= 3);
    t.w(sd(2));
    assert_eq!(t.t.history_size(), hist, "SD leaves the history alone");
    t.assert_rect(1, 1, 4, 3, &["    ", "    ", "0004"]);
}

// ---- DECOM ------------------------------------------------------------------------------

fn decom_set_moves_cursor_to_top_margin() {
    let mut t = Vt::new();
    t.w(stbm(5, 10)).w(cup(7, 7)).w(decset(DECOM));
    assert_eq!(t.cursor(), (1, 5));
    assert_eq!(t.cpr(), (1, 1));
}

fn decom_reset_moves_cursor_home() {
    let mut t = Vt::new();
    t.w(stbm(5, 10))
        .w(decset(DECOM))
        .w(cup(3, 3))
        .w(decreset(DECOM));
    t.assert_cursor(1, 1);
}

fn decom_cpr_is_relative_to_top_margin() {
    let mut t = Vt::new();
    t.w(stbm(5, 10)).w(decset(DECOM)).w(cup(4, 3));
    assert_eq!(t.cursor(), (4, 7));
    assert_eq!(t.cpr(), (4, 3));
}

fn decom_cup_is_relative_and_clamped() {
    let mut t = Vt::new();
    t.w(stbm(5, 10)).w(decset(DECOM)).w(cup(99, 99));
    assert_eq!(t.cursor(), (80, 10));
    assert_eq!(t.cpr(), (80, 6));
}

fn decom_cuu_stops_at_top_margin() {
    let mut t = Vt::new();
    t.w(stbm(5, 10)).w(decset(DECOM)).w(cup(2, 3)).w(cuu(99));
    assert_eq!(t.cursor(), (2, 5));
}

fn decom_cud_stops_at_bottom_margin() {
    let mut t = Vt::new();
    t.w(stbm(5, 10)).w(decset(DECOM)).w(cup(2, 3)).w(cud(99));
    assert_eq!(t.cursor(), (2, 10));
}

fn decom_vpa_is_clamped_to_region() {
    let mut t = Vt::new();
    t.w(stbm(5, 10)).w(decset(DECOM)).w(cup(3, 1)).w(vpa(2));
    assert_eq!(t.cursor(), (3, 6));
    t.w(vpa(50));
    assert_eq!(t.cursor(), (3, 10));
}

fn decom_text_lands_in_region() {
    let mut t = Vt::new();
    t.w(stbm(5, 10))
        .w(decset(DECOM))
        .w(cup(1, 1))
        .w("X")
        .w(cup(3, 2))
        .w("Y");
    t.w(decreset(DECOM)).w(STBM_RESET);
    t.assert_rect(1, 5, 3, 6, &["X  ", "  Y"]);
    t.assert_rect(1, 1, 1, 1, &[" "]);
}

fn decom_lf_at_bottom_margin_scrolls_region() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(decset(DECOM)).w(cup(1, 3)).w(LF);
    assert_eq!(t.cpr(), (1, 3));
    t.w(decreset(DECOM)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "klmno", "pqrst", "     ", "uvwxy"]);
}

fn decom_ri_at_top_margin_scrolls_region() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 4)).w(decset(DECOM)).w(cup(1, 1)).w(RI);
    assert_eq!(t.cpr(), (1, 1));
    t.w(decreset(DECOM)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "     ", "fghij", "klmno", "uvwxy"]);
}

fn decom_without_region_is_absolute() {
    let mut t = Vt::new();
    t.w(decset(DECOM)).w(cup(6, 7));
    assert_eq!(t.cursor(), (6, 7));
    assert_eq!(t.cpr(), (6, 7));
}

fn decom_decstbm_homes_to_new_top_margin() {
    let mut t = Vt::new();
    t.w(stbm(5, 10))
        .w(decset(DECOM))
        .w(cup(3, 3))
        .w(stbm(8, 12));
    assert_eq!(t.cursor(), (1, 8));
    assert_eq!(t.cpr(), (1, 1));
}

fn decom_decrqm() {
    let mut t = Vt::new();
    assert_eq!(t.decrqm(DECOM, true), 2);
    t.w(decset(DECOM));
    assert_eq!(t.decrqm(DECOM, true), 1);
    t.w(decreset(DECOM));
    assert_eq!(t.decrqm(DECOM, true), 2);
}

fn decom_ed_ignores_region() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(stbm(2, 3)).w(decset(DECOM)).w(cup(3, 1)).w(ed(0));
    t.w(decreset(DECOM)).w(STBM_RESET);
    t.assert_rect(1, 1, 5, 5, &["abcde", "fg   ", "     ", "     ", "     "]);
}

// ---- DECLRMM / DECSLRM (not supported) --------------------------------------------------

fn declrmm_decrqm_not_recognized() {
    let mut t = Vt::new();
    assert_eq!(t.decrqm(DECLRMM, true), 0, "DECRQM ?69 says not recognized");
}

fn declrmm_set_has_no_effect() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(cup(3, 2));
    let before = t.screen();
    t.w(decset(DECLRMM));
    assert_eq!(t.screen(), before);
    t.assert_cursor(3, 2);
    assert_eq!(
        t.decrqm(DECLRMM, true),
        0,
        "still not recognized after CSI ? 69 h"
    );
    t.w(decreset(DECLRMM));
    assert_eq!(t.screen(), before);
    t.assert_cursor(3, 2);
}

/// xterm with DECLRMM off: `CSI Pl ; Pr s` is SCOSC (the parameters are ignored).
fn decslrm_acts_as_scosc() {
    let mut t = Vt::new();
    t.w(cup(7, 3)).w("\x1b[5;10s");
    t.assert_cursor(7, 3);
    t.w(cup(1, 1)).w(SCORC);
    t.assert_cursor(7, 3);
}

fn decslrm_after_declrmm_is_still_scosc() {
    let mut t = Vt::new();
    t.w(decset(DECLRMM)).w(cup(4, 4)).w("\x1b[2;6s");
    t.assert_cursor(4, 4);
    t.w(cup(20, 10)).w(SCORC);
    t.assert_cursor(4, 4);
    t.w(decreset(DECLRMM));
}

fn decslrm_does_not_limit_editing() {
    let mut t = Vt::new();
    prep_five(&mut t);
    t.w(decset(DECLRMM)).w("\x1b[2;4s");
    t.w(cup(3, 1)).w(dch(1));
    t.w(cup(3, 2)).w(ich(1));
    t.w(cup(1, 3)).w(dl(1));
    t.w(decreset(DECLRMM));
    t.assert_rect(1, 1, 6, 4, &["abde  ", "fg hij", "pqrst ", "uvwxy "]);
}

fn decslrm_does_not_limit_wrapping() {
    let mut t = Vt::new();
    t.w(decset(DECLRMM))
        .w("\x1b[5;10s")
        .w(cup(8, 1))
        .w("abcdef");
    t.w(decreset(DECLRMM));
    t.assert_rect(8, 1, 13, 1, &["abcdef"]);
    t.assert_rect(1, 2, 5, 2, &["     "]);
    t.w(cup(78, 3)).w("wxyz");
    t.assert_rect(78, 3, 80, 3, &["wxy"]);
    t.assert_rect(1, 4, 1, 4, &["z"]);
}
