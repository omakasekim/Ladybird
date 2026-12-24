//! DECSET / DECRST and SM / RM behaviour (esctest decset, decset_tite_inhibit, sm, rm).
//!
//! Mode flags with no screen effect (DECCKM, DECTCEM, 1007, 2004, mouse) are read back
//! through `Terminal::modes()` / `Terminal::cursor()`; DECRQM replies are in `decrqm.rs`.
//! esctest variants that need DECSLRM are reduced to their top/bottom-margin part (left/right
//! margins are covered once, as not supported, in `margins.rs`).

use crate::case;
use crate::esc::*;
use crate::suite::{Case, Expect::*};
use crate::vt::Vt;

pub fn cases() -> Vec<Case> {
    vec![
        case!(Modes, Pass, decset_decckm),
        case!(Modes, Pass, deckpam_deckpnm),
        case!(
            Modes,
            Unsupported(
                "132-column mode is not offered: DECSET 3 keeps the width at 80 (a pane's size belongs to the client window); xterm resizes when allowColumnMode is on"
            ),
            decset_deccolm_keeps_width
        ),
        case!(Modes, Pass, decset_deccolm_is_ignored),
        case!(
            Modes,
            Unsupported(
                "reverse video (DECSCNM) is not implemented: DECSET 5 changes no cell and no colour"
            ),
            decset_decscnm_is_ignored
        ),
        case!(Modes, Pass, decset_decom),
        case!(Modes, Pass, decset_decom_homes_cursor),
        case!(Modes, Pass, decset_decom_reset_homes_cursor),
        case!(Modes, Pass, decset_decom_ed_is_not_affected),
        case!(Modes, Pass, decset_decawm),
        case!(Modes, Pass, decset_decawm_cursor_at_right_margin),
        case!(Modes, Pass, decset_decawm_tab_does_not_wrap_around),
        case!(Modes, Pass, decset_decawm_off_overwrites_last_column),
        case!(Modes, Pass, decset_decawm_wrap_scrolls_at_bottom),
        case!(Modes, Pass, decset_decawm_wrap_marks_soft_wrapped_row),
        case!(Modes, Pass, decset_decawm_wide_char_at_last_column_wraps),
        case!(Modes, Pass, decset_decawm_off_wide_char_stays_on_line),
        case!(Modes, Pass, decset_decawm_reset_clears_last_column_flag),
        case!(Modes, Pass, decset_more_fix_off_tab_keeps_pending_wrap),
        case!(
            Modes,
            Unsupported(
                "xterm's curses \"more\" fix (DECSET 41) is not implemented: a TAB after a full line does the same with 41 set or reset"
            ),
            decset_more_fix_not_supported
        ),
        case!(Modes, Pass, decset_altbuf),
        case!(Modes, Pass, decset_altbuf_kept_through_a_resize),
        case!(Modes, Pass, decset_altbuf_cleared_by_1049),
        case!(Modes, Pass, decset_opt_altbuf),
        case!(Modes, Pass, decset_opt_altbuf_cursor),
        case!(Modes, Pass, decset_opt_altbuf_cursor_clears_alt_on_enter),
        case!(
            Modes,
            Pass,
            decset_opt_altbuf_cursor_overwrites_main_saved_cursor
        ),
        case!(Modes, Pass, decset_opt_altbuf_cursor_set_twice_is_harmless),
        case!(Modes, Pass, decset_opt_altbuf_cursor_keeps_main_scrollback),
        case!(Modes, Pass, decset_save_restore_cursor),
        case!(Modes, Pass, decset_tite_inhibit_save_restore_cursor_basic),
        case!(Modes, Pass, decset_tite_inhibit_move_to_home_when_not_saved),
        case!(Modes, Pass, decset_tite_inhibit_resets_origin_mode),
        case!(Modes, Pass, decset_tite_inhibit_alt_vs_main),
        case!(Modes, Pass, decset_dectcem),
        case!(Modes, Pass, decset_blinking_cursor),
        case!(Modes, Pass, decset_alternate_scroll),
        case!(Modes, Pass, decset_bracketed_paste),
        case!(Modes, Pass, decset_focus_events),
        case!(Modes, Pass, decset_mouse_tracking),
        case!(Modes, Pass, decset_several_modes_at_once),
        case!(Modes, Pass, decreset_several_modes_at_once),
        case!(Modes, Pass, decset_unknown_mode_is_ignored),
        case!(Modes, Pass, sm_irm),
        case!(Modes, Pass, sm_irm_does_not_wrap_unless_cursor_at_margin),
        case!(Modes, Pass, sm_irm_pushes_chars_off_right_edge),
        case!(Modes, Pass, sm_irm_wide_char),
        case!(Modes, Pass, rm_irm),
        case!(Modes, Pass, sm_lnm),
        case!(Modes, Pass, rm_lnm),
        case!(Modes, Pass, sm_several_modes_at_once),
        case!(Modes, Pass, sm_unknown_mode_is_ignored),
        case!(Modes, Pass, sm_without_question_mark_is_ansi),
    ]
}

// ---- DECCKM / DECKPAM -------------------------------------------------------------------

fn decset_decckm() {
    let mut t = Vt::new();
    assert!(!t.t.modes().app_cursor);
    t.w(decset(DECCKM));
    assert!(t.t.modes().app_cursor);
    t.w(decreset(DECCKM));
    assert!(!t.t.modes().app_cursor);
}

fn deckpam_deckpnm() {
    let mut t = Vt::new();
    assert!(!t.t.modes().app_keypad);
    t.w(DECKPAM);
    assert!(t.t.modes().app_keypad);
    t.w(DECKPNM);
    assert!(!t.t.modes().app_keypad);
}

// ---- DECCOLM / DECSCNM ------------------------------------------------------------------

fn decset_deccolm_keeps_width() {
    let mut t = Vt::new();
    t.w(decset(DECCOLM));
    assert_eq!(t.cols(), 80);
    assert_eq!(t.t.cols(), 80);
    t.w(decreset(DECCOLM));
    assert_eq!(t.cols(), 80);
}

/// xterm with column switching off (its default, allowColumnMode false) ignores DECCOLM
/// completely: no erase, no cursor move, margins kept.
fn decset_deccolm_is_ignored() {
    let mut t = Vt::new();
    t.w(cup(5, 5)).w("xyz").w(stbm(3, 6)).w(cup(2, 4));
    t.w(decset(DECCOLM));
    t.assert_cursor(2, 4);
    t.assert_rect(5, 5, 7, 5, &["xyz"]);
    t.w(decreset(DECCOLM));
    t.assert_cursor(2, 4);
    t.assert_rect(5, 5, 7, 5, &["xyz"]);
    // The region 3-6 still holds: LF at row 6 scrolls inside it.
    t.w(cup(1, 6)).w(LF);
    t.assert_cursor(1, 6);
    t.assert_rect(5, 4, 7, 4, &["xyz"]);
}

fn decset_decscnm_is_ignored() {
    let mut t = Vt::new();
    t.w("ab");
    let (fg, bg) = (t.fg(1, 1), t.bg(1, 1));
    t.w(decset(DECSCNM)).w("c");
    t.assert_rect(1, 1, 3, 1, &["abc"]);
    assert_eq!((t.fg(1, 1), t.bg(1, 1)), (fg, bg));
    assert_eq!((t.fg(3, 1), t.bg(3, 1)), (fg, bg));
    t.assert_cursor(4, 1);
    t.w(decreset(DECSCNM));
    assert_eq!((t.fg(1, 1), t.bg(1, 1)), (fg, bg));
}

// ---- DECOM ------------------------------------------------------------------------------

fn decset_decom() {
    let mut t = Vt::new();
    t.w(stbm(5, 7)).w(decset(DECOM)).w(cup(1, 1)).w("X");
    t.w(STBM_RESET);
    t.assert_rect(1, 5, 1, 5, &["X"]);
}

fn decset_decom_homes_cursor() {
    let mut t = Vt::new();
    t.w(stbm(5, 7)).w(cup(10, 10)).w(decset(DECOM));
    assert_eq!(t.cursor(), (1, 5));
}

fn decset_decom_reset_homes_cursor() {
    let mut t = Vt::new();
    t.w(stbm(5, 7)).w(decset(DECOM)).w(cup(3, 2));
    assert_eq!(t.cursor(), (3, 6));
    t.w(decreset(DECOM));
    assert_eq!(t.cursor(), (1, 1));
}

/// ED is not limited by origin mode.
fn decset_decom_ed_is_not_affected() {
    let mut t = Vt::new();
    t.w(cup(1, 1)).w("a").w(cup(1, 20)).w("b");
    t.w(stbm(5, 7)).w(decset(DECOM)).w(ed(2));
    t.assert_rect(1, 1, 1, 1, &[" "]);
    t.assert_rect(1, 20, 1, 20, &[" "]);
}

// ---- DECAWM -----------------------------------------------------------------------------

fn decset_decawm() {
    let mut t = Vt::new();
    t.w(cup(79, 1)).w(decset(DECAWM)).w("abc");
    t.assert_rect(1, 2, 1, 2, &["c"]);
    t.w(cup(79, 1)).w(decreset(DECAWM)).w("ABC");
    t.assert_rect(79, 1, 80, 1, &["AC"]);
    t.assert_rect(1, 2, 1, 2, &["c"]);
}

/// Writing N+1 chars from column 1: the cursor goes 1, 2, ..., N, N, 2.
fn decset_decawm_cursor_at_right_margin() {
    let mut t = Vt::new();
    t.w(decset(DECAWM));
    assert_eq!(t.cpr().0, 1);
    t.w("x".repeat(78));
    assert_eq!(t.cpr().0, 79);
    t.w("x");
    assert_eq!(t.cpr().0, 80);
    t.w("x");
    assert_eq!(t.cpr().0, 80);
    t.w("x");
    assert_eq!(t.cpr(), (2, 2));
}

fn decset_decawm_tab_does_not_wrap_around() {
    let mut t = Vt::new();
    t.w(decset(DECAWM));
    t.w(HT.repeat(80 / 8 + 2));
    assert_eq!(t.cpr(), (80, 1));
    t.w("X");
    t.assert_rect(80, 1, 80, 1, &["X"]);
}

fn decset_decawm_off_overwrites_last_column() {
    let mut t = Vt::new();
    t.w(decreset(DECAWM)).w(cup(78, 3)).w("abcdef");
    t.assert_rect(78, 3, 80, 3, &["abf"]);
    t.assert_rect(1, 4, 3, 4, &["   "]);
    t.assert_cursor(80, 3);
}

fn decset_decawm_wrap_scrolls_at_bottom() {
    let mut t = Vt::new();
    t.w(cup(1, 1)).w("top").w(cup(80, 24)).w("ab");
    t.assert_rect(80, 23, 80, 23, &["a"]);
    t.assert_rect(1, 24, 1, 24, &["b"]);
    t.assert_rect(1, 1, 3, 1, &["   "]);
    t.assert_cursor(2, 24);
}

fn decset_decawm_wrap_marks_soft_wrapped_row() {
    let mut t = Vt::new();
    t.w("x".repeat(81));
    assert!(t.t.row_wraps(0), "row 1 is soft-wrapped");
    assert!(!t.t.row_wraps(1));
}

/// A wide char that does not fit in the last column wraps whole; the last column stays blank.
fn decset_decawm_wide_char_at_last_column_wraps() {
    let mut t = Vt::new();
    t.w(cup(80, 1)).w("\u{4e2d}");
    t.assert_rect(80, 1, 80, 1, &[" "]);
    assert_eq!(t.ch(1, 2), '\u{4e2d}');
    assert_eq!(t.ch(2, 2), '\0', "spacer half");
    t.assert_cursor(3, 2);
}

/// With DECAWM off, a wide char at the last column never reaches the next line.
fn decset_decawm_off_wide_char_stays_on_line() {
    let mut t = Vt::new();
    t.w(decreset(DECAWM)).w(cup(80, 1)).w("\u{4e2d}");
    t.assert_rect(1, 2, 2, 2, &["  "]);
    assert_eq!(t.cursor().1, 1);
}

/// DEC STD 070: resetting DECAWM clears the last-column flag, so the next char overwrites the
/// last column instead of wrapping.
fn decset_decawm_reset_clears_last_column_flag() {
    let mut t = Vt::new();
    t.w(cup(80, 1)).w("a");
    assert!(t.pending_wrap());
    t.w(decreset(DECAWM)).w(decset(DECAWM)).w("b");
    t.assert_rect(80, 1, 80, 1, &["b"]);
    t.assert_rect(1, 2, 1, 2, &[" "]);
}

/// With DECSET 41 off (xterm's default), a TAB after a full line leaves the cursor in the
/// last column with the wrap still pending, so the next char starts the next line.
fn decset_more_fix_off_tab_keeps_pending_wrap() {
    let mut t = Vt::new();
    t.w(format!("{CR}{LF}")).w("x".repeat(80)).w(HT);
    assert_eq!(t.cpr().0, 80);
    t.w("2");
    t.assert_rect(1, 3, 1, 3, &["2"]);
}

fn decset_more_fix_not_supported() {
    let run = |set: bool| {
        let mut t = Vt::new();
        t.w(if set { decset(41) } else { decreset(41) });
        t.w(format!("{CR}{LF}")).w("x".repeat(80)).w(HT).w("1");
        (t.screen(), t.cursor())
    };
    assert_eq!(run(true), run(false));
    let mut t = Vt::new();
    assert_eq!(t.decrqm(41, true), 0);
}

// ---- alternate screens ------------------------------------------------------------------

/// esctest's alternate-buffer walk for 47 / 1047 / 1049.
/// `clear_on_leave`: re-entering finds the alternate screen empty.
/// `saves_cursor`: leaving restores the cursor from before entering.
/// `moves_on_enter`: entering may move the cursor (1049 restores it on leave instead).
fn alt_buffer_walk(mode: u32, clear_on_leave: bool, saves_cursor: bool, moves_on_enter: bool) {
    let mut t = Vt::new();
    t.w(format!("abc{CR}{LF}abc"));
    let main_pos = t.cursor();
    t.w(decset(mode));
    assert!(
        t.t.modes().alt_screen,
        "DECSET {mode} enters the alternate screen"
    );
    if !moves_on_enter {
        assert_eq!(t.cursor(), main_pos, "cursor kept on enter");
    }
    t.w(ed(2)).w(cup(1, 2)).w(format!("def{CR}{LF}def"));
    t.assert_rect(1, 1, 3, 3, &["   ", "def", "def"]);
    let alt_pos = t.cursor();
    t.w(decreset(mode));
    assert!(!t.t.modes().alt_screen, "DECRESET {mode} leaves it");
    if saves_cursor {
        assert_eq!(t.cursor(), main_pos, "cursor restored on leave");
    } else {
        assert_eq!(t.cursor(), alt_pos, "cursor kept on leave");
    }
    t.assert_rect(1, 1, 3, 3, &["abc", "abc", "   "]);
    let before = t.cursor();
    t.w(decset(mode));
    if !moves_on_enter {
        assert_eq!(t.cursor(), before);
    }
    if clear_on_leave {
        t.assert_rect(1, 1, 3, 3, &["   ", "   ", "   "]);
    } else {
        t.assert_rect(1, 1, 3, 3, &["   ", "def", "def"]);
    }
}

/// 47: switch screens; the alternate screen keeps its contents.
fn decset_altbuf() {
    alt_buffer_walk(47, false, false, false);
}

fn decset_altbuf_kept_through_a_resize() {
    let mut t = Vt::new();
    t.w(decset(47)).w(cup(1, 2)).w("abcdef").w(decreset(47));
    t.t.resize(4, 24);
    t.t.resize(80, 30);
    t.w(decset(47));
    t.assert_rect(1, 2, 6, 2, &["abcd  "]);
}

fn decset_altbuf_cleared_by_1049() {
    let mut t = Vt::new();
    t.w(decset(47)).w(cup(1, 1)).w("abc").w(decreset(47));
    t.w(decset(1049));
    t.assert_rect(1, 1, 3, 1, &["   "]);
    t.w(decreset(1049)).w(decset(47));
    t.assert_rect(1, 1, 3, 1, &["   "]);
}

/// 1047: like 47, but leaving clears the alternate screen first.
fn decset_opt_altbuf() {
    alt_buffer_walk(1047, true, false, false);
}

/// 1049: save cursor + 1047 (and the alternate screen is cleared on entry).
fn decset_opt_altbuf_cursor() {
    alt_buffer_walk(1049, true, true, true);
}

fn decset_opt_altbuf_cursor_clears_alt_on_enter() {
    let mut t = Vt::new();
    t.w("main");
    t.w(decset(1049));
    t.assert_rect(1, 1, 4, 1, &["    "]);
    t.w(cup(1, 1)).w("alt");
    t.w(decreset(1049));
    t.assert_rect(1, 1, 4, 1, &["main"]);
}

/// xterm's 1049 saves the cursor with DECSC's slot, so a DECRC on the main screen afterwards
/// finds the position from when 1049 was set.
fn decset_opt_altbuf_cursor_overwrites_main_saved_cursor() {
    let mut t = Vt::new();
    t.w(cup(2, 3)).w(DECSC).w(cup(5, 5)).w(decset(1049));
    t.w(cup(9, 9)).w(decreset(1049));
    t.assert_cursor(5, 5);
    t.w(cup(1, 1)).w(DECRC);
    t.assert_cursor(5, 5);
}

fn decset_opt_altbuf_cursor_set_twice_is_harmless() {
    let mut t = Vt::new();
    t.w("main")
        .w(decset(1049))
        .w(cup(1, 1))
        .w("alt")
        .w(decset(1049));
    assert!(t.t.modes().alt_screen);
    t.w(decreset(1049));
    assert!(!t.t.modes().alt_screen);
    t.assert_rect(1, 1, 4, 1, &["main"]);
    t.w(decreset(1049));
    assert!(!t.t.modes().alt_screen);
    t.assert_rect(1, 1, 4, 1, &["main"]);
}

/// Scrolling on the alternate screen does not touch the main screen's history.
fn decset_opt_altbuf_cursor_keeps_main_scrollback() {
    let mut t = Vt::new();
    for i in 0..30 {
        t.w(format!("line{i}{CR}{LF}"));
    }
    let hist = t.t.history_size();
    t.w(decset(1049));
    for _ in 0..40 {
        t.w(format!("x{CR}{LF}"));
    }
    t.w(decreset(1049));
    assert_eq!(t.t.history_size(), hist);
    assert_eq!(t.line(1).trim_end(), "line7");
}

// ---- 1048 (save / restore cursor, decset_tite_inhibit) ----------------------------------

const SAVE: &str = "\x1b[?1048h";
const RESTORE: &str = "\x1b[?1048l";

fn decset_save_restore_cursor() {
    let mut t = Vt::new();
    t.w(cup(2, 3)).w(SAVE).w(cup(5, 5)).w(RESTORE);
    t.assert_cursor(2, 3);
}

fn decset_tite_inhibit_save_restore_cursor_basic() {
    let mut t = Vt::new();
    t.w(cup(5, 6)).w(SAVE).w(cup(1, 1)).w(RESTORE);
    t.assert_cursor(5, 6);
}

fn decset_tite_inhibit_move_to_home_when_not_saved() {
    let mut t = Vt::new();
    t.w(RIS).w(cup(5, 6)).w(RESTORE);
    t.assert_cursor(1, 1);
}

fn decset_tite_inhibit_resets_origin_mode() {
    let mut t = Vt::new();
    t.w(cup(5, 6))
        .w(SAVE)
        .w(stbm(5, 7))
        .w(decset(DECOM))
        .w(RESTORE);
    t.w(cup(1, 1)).w("X");
    t.w(STBM_RESET).w(decreset(DECOM));
    t.assert_rect(1, 1, 1, 1, &["X"]);
}

fn decset_tite_inhibit_alt_vs_main() {
    let mut t = Vt::new();
    t.w(cup(2, 3)).w(SAVE).w(decset(1049));
    t.w(cup(6, 7))
        .w(SAVE)
        .w(decreset(1049))
        .w(cup(1, 1))
        .w(RESTORE);
    t.assert_cursor(2, 3);
    t.w(decset(1049)).w(cup(1, 1)).w(RESTORE);
    t.assert_cursor(6, 7);
}

// ---- flag-only modes --------------------------------------------------------------------

fn decset_dectcem() {
    let mut t = Vt::new();
    assert!(t.t.cursor().visible);
    t.w(decreset(DECTCEM));
    assert!(!t.t.cursor().visible);
    t.w(decset(DECTCEM));
    assert!(t.t.cursor().visible);
}

fn decset_blinking_cursor() {
    let mut t = Vt::new();
    t.w(decset(12));
    assert!(t.t.cursor().blinking);
    t.w(decreset(12));
    assert!(!t.t.cursor().blinking);
}

fn decset_alternate_scroll() {
    let mut t = Vt::new();
    t.w(decreset(1007));
    assert!(!t.t.modes().alternate_scroll);
    t.w(decset(1007));
    assert!(t.t.modes().alternate_scroll);
}

fn decset_bracketed_paste() {
    let mut t = Vt::new();
    assert!(!t.t.modes().bracketed_paste);
    t.w(decset(2004));
    assert!(t.t.modes().bracketed_paste);
    t.w(decreset(2004));
    assert!(!t.t.modes().bracketed_paste);
}

fn decset_focus_events() {
    let mut t = Vt::new();
    assert!(!t.t.modes().focus_events);
    t.w(decset(1004));
    assert!(t.t.modes().focus_events);
    t.w(decreset(1004));
    assert!(!t.t.modes().focus_events);
}

fn decset_mouse_tracking() {
    let mut t = Vt::new();
    assert!(!t.t.modes().mouse);
    t.w(decset(1000));
    assert!(t.t.modes().mouse);
    t.w(decset(1002));
    assert!(t.t.modes().mouse_drag);
    t.w(decset(1003));
    assert!(t.t.modes().mouse_motion);
    t.w(decset(1006));
    assert!(t.t.modes().sgr_mouse);
    t.w(decreset(1003)).w(decreset(1006));
    let m = t.t.modes();
    assert!(!m.mouse && !m.sgr_mouse, "{m:?}");
}

fn decset_several_modes_at_once() {
    let mut t = Vt::new();
    t.w("\x1b[?1;2004;1004h");
    let m = t.t.modes();
    assert!(m.app_cursor && m.bracketed_paste && m.focus_events, "{m:?}");
}

fn decreset_several_modes_at_once() {
    let mut t = Vt::new();
    t.w("\x1b[?1;2004;1004h").w("\x1b[?1;25;2004l");
    let m = t.t.modes();
    assert!(
        !m.app_cursor && !m.bracketed_paste && m.focus_events,
        "{m:?}"
    );
    assert!(!t.t.cursor().visible);
}

fn decset_unknown_mode_is_ignored() {
    let mut t = Vt::new();
    t.w("ab");
    let before = t.t.mode();
    assert_eq!(t.query("\x1b[?9999h\x1b[?31337l\x1b[?0h"), "");
    assert_eq!(t.t.mode(), before);
    t.assert_rect(1, 1, 2, 1, &["ab"]);
    t.assert_cursor(3, 1);
}

// ---- SM / RM ----------------------------------------------------------------------------

fn sm_irm() {
    let mut t = Vt::new();
    t.w("abc").w(cup(1, 1)).w(sm(IRM)).w("X");
    t.assert_rect(1, 1, 4, 1, &["Xabc"]);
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

fn sm_irm_pushes_chars_off_right_edge() {
    let mut t = Vt::new();
    t.w(cup(75, 1)).w("abcdef").w(cup(75, 1)).w(sm(IRM)).w("XY");
    t.assert_rect(75, 1, 80, 1, &["XYabcd"]);
    t.assert_rect(1, 2, 2, 2, &["  "]);
}

fn sm_irm_wide_char() {
    let mut t = Vt::new();
    t.w("abc").w(cup(1, 1)).w(sm(IRM)).w("\u{4e2d}");
    t.assert_rect(1, 1, 5, 1, &["\u{4e2d}abc"]);
    t.assert_cursor(3, 1);
}

fn rm_irm() {
    let mut t = Vt::new();
    t.w(sm(IRM)).w(cup(1, 1)).w("X").w(cup(1, 1)).w("W");
    t.w(cup(1, 1)).w(rm(IRM)).w("YZ");
    t.assert_rect(1, 1, 3, 1, &["YZ "]);
}

/// LNM: LF, VT and FF also do a carriage return.
fn sm_lnm() {
    for code in [LF, VT, FF] {
        let mut t = Vt::new();
        t.w(rm(LNM)).w(cup(5, 1)).w(code);
        assert_eq!(t.cpr(), (5, 2), "{code:?} without LNM");
        t.w(sm(LNM)).w(cup(5, 1)).w(code);
        assert_eq!(t.cpr(), (1, 2), "{code:?} with LNM");
    }
}

fn rm_lnm() {
    let mut t = Vt::new();
    t.w(sm(LNM)).w(rm(LNM)).w(cup(5, 1)).w(LF);
    assert_eq!(t.cpr(), (5, 2));
}

fn sm_several_modes_at_once() {
    let mut t = Vt::new();
    t.w("\x1b[4;20h");
    assert!(t.t.mode().contains(lb_term::TermMode::INSERT));
    assert!(t.t.mode().contains(lb_term::TermMode::LINE_FEED_NEW_LINE));
    t.w("\x1b[4;20l");
    assert!(!t.t.mode().contains(lb_term::TermMode::INSERT));
    assert!(!t.t.mode().contains(lb_term::TermMode::LINE_FEED_NEW_LINE));
}

fn sm_unknown_mode_is_ignored() {
    let mut t = Vt::new();
    let before = t.t.mode();
    assert_eq!(t.query("\x1b[9999h\x1b[3h\x1b[0h"), "");
    assert_eq!(t.t.mode(), before);
}

/// `CSI 25 l` / `CSI 7 l` without `?` are ANSI modes: they must not touch DECTCEM / DECAWM.
fn sm_without_question_mark_is_ansi() {
    let mut t = Vt::new();
    t.w("\x1b[25l\x1b[7l\x1b[1h");
    assert!(t.t.cursor().visible);
    assert!(t.t.modes().line_wrap);
    assert!(!t.t.modes().app_cursor);
}
