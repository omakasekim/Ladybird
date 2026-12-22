//! RIS (`ESC c`, full reset) and DECSTR (`CSI ! p`, soft reset) (esctest ris, decstr).
//!
//! xterm's DECSTR resets: DECTCEM on, IRM off, DECOM off, DECAWM back on (xterm's default),
//! DECCKM and DECKPAM off, full-screen margins, charsets (G0-G3, GL), SGR, and the saved cursor
//! (to home). It leaves the cursor, the screen, tab stops and the alternate screen alone.

use crate::case;
use crate::esc::*;
use crate::suite::{Case, Expect::*};
use crate::vt::Vt;
use lb_term::{CellFlags, Color, TermEvent, TermMode};

pub fn cases() -> Vec<Case> {
    vec![
        // RIS.
        case!(Reset, Pass, ris_clears_screen),
        case!(Reset, Pass, ris_cursor_to_origin),
        case!(Reset, Pass, ris_reset_tabs),
        case!(Reset, Pass, ris_exit_alt_screen),
        case!(
            Reset,
            KnownFail(
                "the alternate buffer is blank after RIS + DECSET 47: alacritty_terminal Term::reset_state resets inactive_grid and Term::swap_alt clears the alternate grid on every entry; xterm keeps its contents"
            ),
            ris_exit_alt_screen_keeps_alt_contents
        ),
        case!(
            Reset,
            Unsupported(
                "132-column mode is not implemented: after DECSET 3 and RIS the width is still 80"
            ),
            ris_reset_deccolm
        ),
        case!(Reset, Pass, ris_reset_decom),
        case!(Reset, Pass, ris_remove_margins),
        case!(Reset, Pass, ris_resets_sgr),
        case!(Reset, Pass, ris_resets_charsets),
        case!(Reset, Pass, ris_resets_shift_out),
        case!(Reset, Pass, ris_resets_irm),
        case!(Reset, Pass, ris_resets_lnm),
        case!(Reset, Pass, ris_resets_decawm),
        case!(Reset, Pass, ris_resets_dectcem),
        case!(Reset, Pass, ris_resets_decckm_and_keypad),
        case!(Reset, Pass, ris_resets_bracketed_paste_focus_and_mouse),
        case!(Reset, Pass, ris_resets_saved_cursor),
        case!(Reset, Pass, ris_clears_pending_wrap),
        case!(Reset, Pass, ris_resets_cursor_style),
        case!(Reset, Pass, ris_clears_title_stack),
        case!(Reset, Pass, ris_keeps_title),
        case!(Reset, Pass, ris_resets_osc4_colors),
        case!(Reset, Pass, ris_resets_dynamic_colors),
        case!(Reset, Pass, ris_resets_modify_other_keys),
        case!(Reset, Pass, ris_resets_kitty_keyboard_flags),
        case!(Reset, Pass, ris_does_not_reply),
        case!(Reset, Pass, ris_twice_is_harmless),
        // DECSTR.
        case!(Reset, Pass, decstr_decsc),
        case!(Reset, Pass, decstr_irm),
        case!(Reset, Pass, decstr_decom),
        case!(Reset, Pass, decstr_decom_soft_reset_then_home),
        case!(Reset, Pass, decstr_decawm),
        case!(Reset, Pass, decstr_decawm_stays_on),
        case!(
            Reset,
            Unsupported(
                "reverse wraparound (?45) is not implemented, so BS stays in column 1 with or without DECSTR"
            ),
            decstr_reverse_wraparound
        ),
        case!(Reset, Pass, decstr_stbm),
        case!(Reset, Pass, decstr_dectcem),
        case!(Reset, Pass, decstr_decckm),
        case!(Reset, Pass, decstr_deckpam),
        case!(Reset, Pass, decstr_sgr),
        case!(Reset, Pass, decstr_charsets),
        case!(Reset, Pass, decstr_shift_out),
        case!(Reset, Pass, decstr_decrqm_after_reset),
        case!(Reset, Pass, decstr_cursor_stays_put),
        case!(Reset, Pass, decstr_screen_unchanged),
        case!(Reset, Pass, decstr_keeps_tabs),
        case!(Reset, Pass, decstr_keeps_alt_screen),
        case!(Reset, Pass, decstr_keeps_title),
        case!(Reset, Pass, decstr_does_not_reply),
    ]
}

// ---- RIS --------------------------------------------------------------------------------

fn ris_clears_screen() {
    let mut t = Vt::new();
    t.w("x");
    t.w(RIS);
    t.assert_rect(1, 1, 1, 1, &[" "]);
    t.assert_screen(&[]);
}

fn ris_cursor_to_origin() {
    let mut t = Vt::new();
    t.w(cup(5, 6)).w(RIS);
    t.assert_cursor(1, 1);
}

fn ris_reset_tabs() {
    let mut t = Vt::new();
    t.w(HTS).w(cuf(1)).w(HTS).w(cuf(1)).w(HTS);
    t.w(RIS).w(HT);
    t.assert_cursor(9, 1);
}

fn ris_exit_alt_screen() {
    let mut t = Vt::new();
    t.w("m").w(decset(1049)).w(cup(1, 1)).w("a");
    t.w(RIS);
    assert!(!t.t.modes().alt_screen);
    t.assert_rect(1, 1, 1, 1, &[" "]);
    assert_eq!(t.decrqm(1049, true), 2);
}

/// xterm: RIS goes back to the main screen but does not erase the alternate buffer.
fn ris_exit_alt_screen_keeps_alt_contents() {
    let mut t = Vt::new();
    t.w("m").w(decset(47)).w(cup(1, 1)).w("a");
    t.w(RIS);
    t.assert_rect(1, 1, 1, 1, &[" "]);
    t.w(decset(47));
    t.assert_rect(1, 1, 1, 1, &["a"]);
}

fn ris_reset_deccolm() {
    let mut t = Vt::new();
    t.w(decset(DECCOLM)).w(RIS);
    assert_eq!(t.cols(), 80);
}

fn ris_reset_decom() {
    let mut t = Vt::new();
    t.w(stbm(5, 7)).w(decset(DECOM)).w(RIS);
    t.w(cup(1, 1)).w("X").w(STBM_RESET);
    t.assert_rect(1, 1, 1, 1, &["X"]);
    assert!(!t.t.mode().contains(TermMode::ORIGIN));
}

fn ris_remove_margins() {
    let mut t = Vt::new();
    t.w(stbm(4, 6)).w(RIS);
    t.w(cup(3, 4)).w(cub(1));
    t.assert_cursor(2, 4);
    t.w(cuu(1));
    t.assert_cursor(2, 3);
    t.w(cup(5, 6)).w(cuf(1));
    t.assert_cursor(6, 6);
    t.w(cud(1));
    t.assert_cursor(6, 7);
    // And LF at the bottom scrolls the whole screen.
    t.w(cup(1, 1)).w("top").w(cup(1, 24)).w(LF);
    t.assert_rect(1, 1, 3, 1, &["   "]);
}

fn ris_resets_sgr() {
    let mut t = Vt::new();
    let (fg, bg) = (t.fg(1, 1), t.bg(1, 1));
    t.w(sgr("1;4;7;31;42")).w(RIS).w("x");
    assert_eq!(t.fg(1, 1), fg);
    assert_eq!(t.bg(1, 1), bg);
    let f = t.flags(1, 1);
    assert!(
        !f.intersects(CellFlags::BOLD | CellFlags::UNDERLINE | CellFlags::INVERSE),
        "{f:?}"
    );
}

fn ris_resets_charsets() {
    let mut t = Vt::new();
    t.w("\x1b(0").w(RIS).w("q");
    t.assert_rect(1, 1, 1, 1, &["q"]);
}

fn ris_resets_shift_out() {
    let mut t = Vt::new();
    t.w("\x1b)0").w(SO).w(RIS).w("q");
    t.assert_rect(1, 1, 1, 1, &["q"]);
}

fn ris_resets_irm() {
    let mut t = Vt::new();
    t.w(sm(IRM)).w(RIS).w("a").w(cup(1, 1)).w("b");
    t.assert_rect(1, 1, 2, 1, &["b "]);
}

fn ris_resets_lnm() {
    let mut t = Vt::new();
    t.w(sm(LNM)).w(RIS).w(cup(5, 1)).w(LF);
    t.assert_cursor(5, 2);
}

fn ris_resets_decawm() {
    let mut t = Vt::new();
    t.w(decreset(DECAWM)).w(RIS).w(cup(80, 1)).w("ab");
    t.assert_rect(1, 2, 1, 2, &["b"]);
}

fn ris_resets_dectcem() {
    let mut t = Vt::new();
    t.w(decreset(DECTCEM)).w(RIS);
    assert!(t.t.cursor().visible);
}

fn ris_resets_decckm_and_keypad() {
    let mut t = Vt::new();
    t.w(decset(DECCKM)).w(DECKPAM).w(RIS);
    let m = t.t.modes();
    assert!(!m.app_cursor && !m.app_keypad, "{m:?}");
}

fn ris_resets_bracketed_paste_focus_and_mouse() {
    let mut t = Vt::new();
    t.w("\x1b[?2004;1004;1002;1006h").w(RIS);
    let m = t.t.modes();
    assert!(
        !m.bracketed_paste && !m.focus_events && !m.mouse && !m.sgr_mouse,
        "{m:?}"
    );
}

fn ris_resets_saved_cursor() {
    let mut t = Vt::new();
    t.w(cup(5, 6)).w(DECSC).w(RIS).w(cup(3, 3)).w(DECRC);
    t.assert_cursor(1, 1);
}

fn ris_clears_pending_wrap() {
    let mut t = Vt::new();
    t.w(cup(80, 1)).w("a").w(RIS);
    assert!(!t.pending_wrap());
    t.w("b");
    t.assert_rect(1, 1, 2, 1, &["b "]);
}

fn ris_resets_cursor_style() {
    let mut t = Vt::new();
    let before = t.t.cursor();
    t.w("\x1b[5 q").w(RIS);
    let after = t.t.cursor();
    assert_eq!(
        (after.shape, after.blinking),
        (before.shape, before.blinking)
    );
}

/// XTWINOPS 22/23 title stack: RIS empties it, so a later pop changes nothing.
fn ris_clears_title_stack() {
    let mut t = Vt::new();
    t.w(osc("2;one")).w("\x1b[22t").w(RIS);
    t.w(osc("2;two")).w("\x1b[23t");
    assert_eq!(t.t.title(), "two");
}

/// xterm's full reset leaves the window title alone.
fn ris_keeps_title() {
    let mut t = Vt::new();
    t.w(osc("2;hello"));
    assert_eq!(t.t.title(), "hello");
    t.events();
    t.w(RIS);
    assert_eq!(t.t.title(), "hello");
    assert!(!t.events().contains(&TermEvent::ResetTitle));
}

fn ris_resets_osc4_colors() {
    let mut t = Vt::new();
    t.w(osc("4;1;rgb:12/34/56"));
    assert_eq!(t.t.color_override(1), Some([0x12, 0x34, 0x56]));
    t.w(RIS);
    assert_eq!(t.t.color_override(1), None);
}

fn ris_resets_dynamic_colors() {
    let mut t = Vt::new();
    t.w(osc("10;rgb:12/34/56")).w(osc("11;rgb:65/43/21"));
    assert!(t.t.color_override(256).is_some());
    t.w(RIS);
    assert_eq!(t.t.color_override(256), None);
    assert_eq!(t.t.color_override(257), None);
}

fn ris_resets_modify_other_keys() {
    let mut t = Vt::new();
    t.w("\x1b[>4;2m");
    assert_eq!(t.t.modes().modify_other_keys, 2);
    t.w(RIS);
    assert_eq!(t.t.modes().modify_other_keys, 0);
}

fn ris_resets_kitty_keyboard_flags() {
    let mut t = Vt::new();
    t.w("\x1b[>1u");
    let set = t.t.modes().kitty_flags;
    t.w(RIS);
    assert_eq!(t.t.modes().kitty_flags, 0, "was {set}");
    assert_eq!(t.query("\x1b[?u").replace("\x1b[?0u", ""), "");
}

fn ris_does_not_reply() {
    let mut t = Vt::new();
    assert_eq!(t.query(RIS), "");
}

fn ris_twice_is_harmless() {
    let mut t = Vt::new();
    t.w("abc").w(RIS).w(RIS).w("d");
    t.assert_rect(1, 1, 3, 1, &["d  "]);
    t.assert_cursor(2, 1);
}

// ---- DECSTR -----------------------------------------------------------------------------

fn decstr_decsc() {
    let mut t = Vt::new();
    t.w(cup(5, 6)).w(DECSC).w(DECSTR).w(DECRC);
    t.assert_cursor(1, 1);
}

fn decstr_irm() {
    let mut t = Vt::new();
    t.w(sm(IRM)).w(DECSTR);
    t.w(cup(1, 1)).w("a").w(cup(1, 1)).w("b");
    t.assert_rect(1, 1, 2, 1, &["b "]);
}

fn decstr_decom() {
    let mut t = Vt::new();
    t.w(stbm(3, 4)).w(decset(DECOM)).w(DECSTR);
    t.w(stbm(4, 5)).w(cup(1, 1)).w("X");
    t.w(decreset(DECOM)).w(STBM_RESET);
    t.assert_rect(1, 1, 3, 4, &["X  ", "   ", "   ", "   "]);
}

/// esctest DECSET_DECOM_SoftReset, without the left/right margins.
fn decstr_decom_soft_reset_then_home() {
    let mut t = Vt::new();
    t.w(stbm(5, 7)).w(decset(DECOM)).w(DECSTR);
    t.w(cha(1)).w(vpa(1)).w("X");
    t.assert_rect(1, 1, 1, 1, &["X"]);
}

/// xterm: DECSTR turns autowrap back on (its default), even after DECRESET 7.
fn decstr_decawm() {
    let mut t = Vt::new();
    t.w(decreset(DECAWM)).w(DECSTR);
    t.w(cup(79, 1)).w("xxx");
    assert_eq!(t.cpr(), (2, 2));
}

fn decstr_decawm_stays_on() {
    let mut t = Vt::new();
    t.w(decset(DECAWM)).w(DECSTR);
    t.w(cup(79, 1)).w("xxx");
    assert_eq!(t.cpr(), (2, 2));
}

fn decstr_reverse_wraparound() {
    let mut t = Vt::new();
    t.w(decset(REVERSE_WRAP)).w(DECSTR).w(cup(1, 2)).w(BS);
    assert_eq!(t.cpr().0, 1);
}

fn decstr_stbm() {
    let mut t = Vt::new();
    t.w(stbm(3, 4)).w(DECSTR);
    t.w(cup(1, 4)).w(format!("{CR}{LF}"));
    assert_eq!(t.cpr().1, 5);
}

fn decstr_dectcem() {
    let mut t = Vt::new();
    t.w(decreset(DECTCEM)).w(DECSTR);
    assert!(t.t.cursor().visible);
}

fn decstr_decckm() {
    let mut t = Vt::new();
    t.w(decset(DECCKM)).w(DECSTR);
    assert!(!t.t.modes().app_cursor);
}

fn decstr_deckpam() {
    let mut t = Vt::new();
    t.w(DECKPAM).w(DECSTR);
    assert!(!t.t.modes().app_keypad);
}

fn decstr_sgr() {
    let mut t = Vt::new();
    t.w("a");
    let fg = t.fg(1, 1);
    t.w(sgr("1;31")).w(DECSTR).w("b");
    assert_eq!(t.fg(2, 1), fg);
    assert!(!t.flags(2, 1).contains(CellFlags::BOLD));
    assert!(!matches!(t.fg(2, 1), Color::Indexed(1)));
}

fn decstr_charsets() {
    let mut t = Vt::new();
    t.w("\x1b(0").w(DECSTR).w("q");
    t.assert_rect(1, 1, 1, 1, &["q"]);
}

fn decstr_shift_out() {
    let mut t = Vt::new();
    t.w("\x1b)0").w(SO).w(DECSTR).w("q");
    t.assert_rect(1, 1, 1, 1, &["q"]);
}

/// The modes DECSTR resets, read back with DECRQM.
fn decstr_decrqm_after_reset() {
    let mut t = Vt::new();
    t.w(sm(IRM))
        .w(decset(DECOM))
        .w(decset(DECCKM))
        .w(decreset(DECTCEM))
        .w(decreset(DECAWM));
    t.w(DECSTR);
    assert_eq!(t.decrqm(IRM, false), 2, "IRM");
    assert_eq!(t.decrqm(DECOM, true), 2, "DECOM");
    assert_eq!(t.decrqm(DECCKM, true), 2, "DECCKM");
    assert_eq!(t.decrqm(DECTCEM, true), 1, "DECTCEM");
    assert_eq!(t.decrqm(DECAWM, true), 1, "DECAWM");
}

fn decstr_cursor_stays_put() {
    let mut t = Vt::new();
    t.w(cup(5, 6)).w(DECSTR);
    t.assert_cursor(5, 6);
}

fn decstr_screen_unchanged() {
    let mut t = Vt::new();
    t.w("hello").w(cup(1, 3)).w("world").w(DECSTR);
    t.assert_screen(&["hello", "", "world"]);
}

fn decstr_keeps_tabs() {
    let mut t = Vt::new();
    t.w(tbc(3)).w(cup(5, 1)).w(HTS).w(DECSTR).w(cup(1, 1)).w(HT);
    t.assert_cursor(5, 1);
}

fn decstr_keeps_alt_screen() {
    let mut t = Vt::new();
    t.w(decset(1049)).w("alt").w(DECSTR);
    assert!(t.t.modes().alt_screen);
    t.assert_rect(1, 1, 3, 1, &["alt"]);
}

fn decstr_keeps_title() {
    let mut t = Vt::new();
    t.w(osc("2;kept")).w(DECSTR);
    assert_eq!(t.t.title(), "kept");
}

fn decstr_does_not_reply() {
    let mut t = Vt::new();
    assert_eq!(t.query(DECSTR), "");
}
