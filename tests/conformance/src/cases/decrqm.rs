//! DECRQM (`CSI [?] Ps $ p`) for ANSI and DEC private modes (esctest decrqm).
//!
//! The reply is `CSI [?] Ps ; Pm $ y`, Pm = 0 not recognized, 1 set, 2 reset, 3 permanently
//! set, 4 permanently reset. Modes lb_term implements get a set / reset round trip; modes it
//! does not implement must answer 0 (or, where xterm says so, 4) and leave the screen alone.

use crate::case;
use crate::esc::*;
use crate::suite::{Case, Expect::*};
use crate::vt::{Vt, reply_is_safe};

pub fn cases() -> Vec<Case> {
    vec![
        case!(Decrqm, Pass, decrqm_reply_format),
        case!(Decrqm, Pass, decrqm_reply_is_safe_for_every_mode),
        case!(Decrqm, Pass, decrqm_does_not_change_screen_or_cursor),
        // ANSI modes.
        case!(
            Decrqm,
            Unsupported(
                "KAM (keyboard lock) is not implemented on purpose: a program must not lock the user's keyboard; DECRQM says 0"
            ),
            decrqm_ansi_kam
        ),
        case!(Decrqm, Pass, decrqm_ansi_irm),
        case!(
            Decrqm,
            Unsupported("SRM (local echo) is not implemented; DECRQM says 0"),
            decrqm_ansi_srm
        ),
        case!(Decrqm, Pass, decrqm_ansi_lnm),
        case!(
            Decrqm,
            Unsupported("GATM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)"),
            decrqm_ansi_gatm
        ),
        case!(
            Decrqm,
            Unsupported("SRTM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)"),
            decrqm_ansi_srtm
        ),
        case!(
            Decrqm,
            Unsupported("VEM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)"),
            decrqm_ansi_vem
        ),
        case!(
            Decrqm,
            Unsupported("HEM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)"),
            decrqm_ansi_hem
        ),
        case!(
            Decrqm,
            Unsupported("PUM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)"),
            decrqm_ansi_pum
        ),
        case!(
            Decrqm,
            Unsupported("FEAM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)"),
            decrqm_ansi_feam
        ),
        case!(
            Decrqm,
            Unsupported("FETM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)"),
            decrqm_ansi_fetm
        ),
        case!(
            Decrqm,
            Unsupported("MATM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)"),
            decrqm_ansi_matm
        ),
        case!(
            Decrqm,
            Unsupported("TTM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)"),
            decrqm_ansi_ttm
        ),
        case!(
            Decrqm,
            Unsupported("SATM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)"),
            decrqm_ansi_satm
        ),
        case!(
            Decrqm,
            Unsupported("TSM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)"),
            decrqm_ansi_tsm
        ),
        case!(
            Decrqm,
            Unsupported("EBM is not recognized: DECRQM says 0, xterm says 4 (permanently reset)"),
            decrqm_ansi_ebm
        ),
        case!(Decrqm, Pass, decrqm_ansi_unknown_mode),
        case!(Decrqm, Pass, decrqm_ansi_form_of_dec_mode_is_unknown),
        // DEC private modes.
        case!(Decrqm, Pass, decrqm_dec_decckm),
        case!(
            Decrqm,
            Unsupported(
                "132-column mode is not offered (the pane size belongs to the window): DECRQM ?3 says 4, permanently reset (0 would also do)"
            ),
            decrqm_dec_deccolm
        ),
        case!(
            Decrqm,
            Unsupported("smooth scroll (DECSCLM) is not implemented; DECRQM says 0"),
            decrqm_dec_decsclm
        ),
        case!(
            Decrqm,
            Unsupported("reverse video (DECSCNM) is not implemented; DECRQM says 0"),
            decrqm_dec_decscnm
        ),
        case!(Decrqm, Pass, decrqm_dec_decom),
        case!(Decrqm, Pass, decrqm_dec_decawm),
        case!(
            Decrqm,
            Unsupported(
                "auto-repeat (DECARM) belongs to the client's keyboard; DECRQM says 0 (xterm says 4)"
            ),
            decrqm_dec_decarm
        ),
        case!(
            Decrqm,
            Unsupported("X10 mouse (?9) is not implemented; DECRQM says 0"),
            decrqm_dec_x10_mouse
        ),
        case!(Decrqm, Pass, decrqm_dec_blinking_cursor),
        case!(
            Decrqm,
            Unsupported("printing (DECPFF) is not implemented; DECRQM says 0"),
            decrqm_dec_decpff
        ),
        case!(
            Decrqm,
            Unsupported("printing (DECPEX) is not implemented; DECRQM says 0"),
            decrqm_dec_decpex
        ),
        case!(Decrqm, Pass, decrqm_dec_dectcem),
        case!(
            Decrqm,
            Unsupported(
                "national replacement charsets (DECNRCM) are not implemented; DECRQM says 0"
            ),
            decrqm_dec_decnrcm
        ),
        case!(
            Decrqm,
            Unsupported("reverse wraparound (?45) is not implemented; DECRQM says 0"),
            decrqm_dec_reverse_wraparound
        ),
        case!(Decrqm, Pass, decrqm_dec_altbuf),
        case!(
            Decrqm,
            Unsupported(
                "horizontal cursor coupling (DECHCCM) is not recognized: DECRQM says 0, xterm says 4"
            ),
            decrqm_dec_dechccm
        ),
        case!(
            Decrqm,
            Unsupported("DECNKM (?66) is not implemented (DECKPAM / DECKPNM are); DECRQM says 0"),
            decrqm_dec_decnkm
        ),
        case!(
            Decrqm,
            Unsupported("DECBKM (?67, backspace sends BS) is not implemented; DECRQM says 0"),
            decrqm_dec_decbkm
        ),
        case!(
            Decrqm,
            Unsupported("left/right margins (DECLRMM ?69) are not implemented; DECRQM says 0"),
            decrqm_dec_declrmm
        ),
        case!(
            Decrqm,
            Unsupported("DECNCSM (?95) is meaningless without 132-column mode; DECRQM says 0"),
            decrqm_dec_decncsm
        ),
        case!(Decrqm, Pass, decrqm_dec_mouse_1000),
        case!(
            Decrqm,
            Unsupported(
                "highlight mouse tracking (?1001) is not implemented (it needs a host reply protocol); DECRQM says 0"
            ),
            decrqm_dec_mouse_1001
        ),
        case!(Decrqm, Pass, decrqm_dec_mouse_1002),
        case!(Decrqm, Pass, decrqm_dec_mouse_1003),
        case!(Decrqm, Pass, decrqm_dec_focus_1004),
        case!(Decrqm, Pass, decrqm_dec_utf8_mouse_1005),
        case!(Decrqm, Pass, decrqm_dec_sgr_mouse_1006),
        case!(Decrqm, Pass, decrqm_dec_alternate_scroll_1007),
        case!(
            Decrqm,
            Unsupported("urxvt mouse encoding (?1015) is not implemented; DECRQM says 0"),
            decrqm_dec_urxvt_mouse_1015
        ),
        case!(Decrqm, Pass, decrqm_dec_sgr_pixel_mouse_1016),
        case!(Decrqm, Pass, decrqm_dec_urgency_1042),
        case!(Decrqm, Pass, decrqm_dec_opt_altbuf_1047),
        case!(Decrqm, Pass, decrqm_dec_save_cursor_1048),
        case!(Decrqm, Pass, decrqm_dec_opt_altbuf_cursor_1049),
        case!(Decrqm, Pass, decrqm_dec_bracketed_paste_2004),
        case!(Decrqm, Pass, decrqm_dec_sync_2026_recognized),
        case!(
            Decrqm,
            Unsupported(
                "grapheme cluster mode (?2027) is not reported, although clustering is always on; DECRQM says 0 (3, permanently set, would also be right)"
            ),
            decrqm_dec_grapheme_2027
        ),
        case!(Decrqm, Pass, decrqm_dec_unknown_mode),
        case!(Decrqm, Pass, decrqm_initial_state),
        case!(
            Decrqm,
            Policy(
                "alternate scroll (?1007) starts on (alacritty_terminal TermMode::default) so the wheel scrolls full-screen programs that do not ask for the mouse; xterm starts with it off"
            ),
            decrqm_initial_alternate_scroll_on
        ),
        case!(
            Decrqm,
            Policy(
                "urgency on BEL (?1042) starts on (alacritty_terminal TermMode::default) so a bell marks the pane; xterm starts with it off"
            ),
            decrqm_initial_urgency_on
        ),
        case!(Decrqm, Pass, decrqm_mouse_tracking_modes_are_exclusive),
        case!(Decrqm, Pass, decrqm_mouse_encodings_are_exclusive),
        case!(Decrqm, Pass, decrqm_1049_reflects_alt_screen),
        case!(Decrqm, Pass, decrqm_multiple_queries_answer_in_order),
    ]
}

// ---- helpers ----------------------------------------------------------------------------

/// esctest's modifiable-mode check: flip the mode both ways and read it back each time.
#[track_caller]
fn round_trip(mode: u32, private: bool) {
    let mut t = Vt::new();
    let (set, reset) = if private {
        (decset(mode), decreset(mode))
    } else {
        (sm(mode), rm(mode))
    };
    let before = t.decrqm(mode, private);
    assert!(
        before == 1 || before == 2,
        "initial state {before} for {mode}"
    );
    if before == 2 {
        t.w(&set);
        assert_eq!(t.decrqm(mode, private), 1, "after set {mode}");
        t.w(&reset);
        assert_eq!(t.decrqm(mode, private), 2, "after reset {mode}");
    } else {
        t.w(&reset);
        assert_eq!(t.decrqm(mode, private), 2, "after reset {mode}");
        t.w(&set);
        assert_eq!(t.decrqm(mode, private), 1, "after set {mode}");
    }
}

/// An unimplemented mode answers 0 before and after an attempt to set it, and setting it
/// changes nothing on screen. `also` lists another acceptable answer (xterm's 4).
#[track_caller]
fn not_recognized(mode: u32, private: bool, also: Option<u8>) {
    let mut t = Vt::new();
    let ok = |v: u8| v == 0 || Some(v) == also;
    let v = t.decrqm(mode, private);
    assert!(ok(v), "mode {mode} answered {v}");
    t.w("abc").w(cup(2, 1));
    let set = if private { decset(mode) } else { sm(mode) };
    t.w(&set);
    let v = t.decrqm(mode, private);
    assert!(ok(v), "mode {mode} answered {v} after set");
    t.assert_rect(1, 1, 3, 1, &["abc"]);
    t.assert_cursor(2, 1);
}

fn permanently_reset_ansi(mode: u32) {
    not_recognized(mode, false, Some(4));
}

// ---- general ----------------------------------------------------------------------------

fn decrqm_reply_format() {
    let mut t = Vt::new();
    let r = t.query("\x1b[4$p");
    assert_eq!(r, "\x1b[4;2$y");
    let r = t.query("\x1b[?7$p");
    assert_eq!(r, "\x1b[?7;1$y");
}

fn decrqm_reply_is_safe_for_every_mode() {
    let mut t = Vt::new();
    for m in (0..=100).chain([1000, 1001, 1004, 1006, 1049, 2004, 2026, 2027, 9999, 65535]) {
        for q in ["", "?"] {
            let r = t.query(format!("\x1b[{q}{m}$p"));
            assert!(reply_is_safe(&r), "unsafe reply {r:?}");
            assert!(
                r.starts_with(&format!("\x1b[{q}")) && r.ends_with("$y"),
                "{q}{m}: {r:?}"
            );
        }
    }
}

fn decrqm_does_not_change_screen_or_cursor() {
    let mut t = Vt::new();
    t.w("hello").w(cup(3, 4));
    t.query("\x1b[4$p\x1b[?25$p\x1b[?1049$p\x1b[?9999$p");
    t.assert_cursor(3, 4);
    t.assert_rect(1, 1, 5, 1, &["hello"]);
}

// ---- ANSI modes -------------------------------------------------------------------------

fn decrqm_ansi_kam() {
    not_recognized(2, false, None);
}
fn decrqm_ansi_irm() {
    round_trip(IRM, false);
}
fn decrqm_ansi_srm() {
    not_recognized(12, false, None);
}
fn decrqm_ansi_lnm() {
    round_trip(LNM, false);
}
fn decrqm_ansi_gatm() {
    permanently_reset_ansi(1);
}
fn decrqm_ansi_srtm() {
    permanently_reset_ansi(5);
}
fn decrqm_ansi_vem() {
    permanently_reset_ansi(7);
}
fn decrqm_ansi_hem() {
    permanently_reset_ansi(10);
}
fn decrqm_ansi_pum() {
    permanently_reset_ansi(11);
}
fn decrqm_ansi_feam() {
    permanently_reset_ansi(13);
}
fn decrqm_ansi_fetm() {
    permanently_reset_ansi(14);
}
fn decrqm_ansi_matm() {
    permanently_reset_ansi(15);
}
fn decrqm_ansi_ttm() {
    permanently_reset_ansi(16);
}
fn decrqm_ansi_satm() {
    permanently_reset_ansi(17);
}
fn decrqm_ansi_tsm() {
    permanently_reset_ansi(18);
}
fn decrqm_ansi_ebm() {
    permanently_reset_ansi(19);
}

fn decrqm_ansi_unknown_mode() {
    let mut t = Vt::new();
    assert_eq!(t.decrqm(9999, false), 0);
}

/// `CSI 25 $ p` asks about ANSI mode 25, which does not exist; DECTCEM is only `?25`.
fn decrqm_ansi_form_of_dec_mode_is_unknown() {
    let mut t = Vt::new();
    assert_eq!(t.decrqm(25, false), 0);
    assert_eq!(t.decrqm(25, true), 1);
}

// ---- DEC private modes ------------------------------------------------------------------

fn decrqm_dec_decckm() {
    round_trip(DECCKM, true);
}

fn decrqm_dec_deccolm() {
    not_recognized(DECCOLM, true, Some(4));
}

fn decrqm_dec_decsclm() {
    not_recognized(4, true, None);
}
fn decrqm_dec_decscnm() {
    not_recognized(DECSCNM, true, None);
}
fn decrqm_dec_decom() {
    round_trip(DECOM, true);
}
fn decrqm_dec_decawm() {
    round_trip(DECAWM, true);
}
fn decrqm_dec_decarm() {
    not_recognized(8, true, Some(4));
}
fn decrqm_dec_x10_mouse() {
    not_recognized(9, true, None);
}
fn decrqm_dec_blinking_cursor() {
    round_trip(12, true);
}
fn decrqm_dec_decpff() {
    not_recognized(18, true, None);
}
fn decrqm_dec_decpex() {
    not_recognized(19, true, None);
}
fn decrqm_dec_dectcem() {
    round_trip(DECTCEM, true);
}
fn decrqm_dec_decnrcm() {
    not_recognized(42, true, None);
}
fn decrqm_dec_reverse_wraparound() {
    not_recognized(REVERSE_WRAP, true, None);
}
fn decrqm_dec_altbuf() {
    round_trip(47, true);
}
fn decrqm_dec_dechccm() {
    not_recognized(60, true, Some(4));
}
fn decrqm_dec_decnkm() {
    not_recognized(66, true, None);
}
fn decrqm_dec_decbkm() {
    not_recognized(67, true, None);
}
fn decrqm_dec_declrmm() {
    not_recognized(DECLRMM, true, None);
}
fn decrqm_dec_decncsm() {
    not_recognized(95, true, None);
}
fn decrqm_dec_mouse_1000() {
    round_trip(1000, true);
}
fn decrqm_dec_mouse_1001() {
    not_recognized(1001, true, None);
}
fn decrqm_dec_mouse_1002() {
    round_trip(1002, true);
}
fn decrqm_dec_mouse_1003() {
    round_trip(1003, true);
}
fn decrqm_dec_focus_1004() {
    round_trip(1004, true);
}
fn decrqm_dec_utf8_mouse_1005() {
    round_trip(1005, true);
}
fn decrqm_dec_sgr_mouse_1006() {
    round_trip(1006, true);
}
fn decrqm_dec_alternate_scroll_1007() {
    round_trip(1007, true);
}
fn decrqm_dec_urxvt_mouse_1015() {
    not_recognized(1015, true, None);
}
fn decrqm_dec_sgr_pixel_mouse_1016() {
    round_trip(1016, true);
}
fn decrqm_dec_urgency_1042() {
    round_trip(1042, true);
}
fn decrqm_dec_opt_altbuf_1047() {
    round_trip(1047, true);
}
fn decrqm_dec_save_cursor_1048() {
    // Recognized; reset before any save.
    let mut t = Vt::new();
    assert_eq!(t.decrqm(1048, true), 2);
    t.w(decset(1048));
    let v = t.decrqm(1048, true);
    assert!(v == 1 || v == 2, "?1048 answered {v}");
}
fn decrqm_dec_opt_altbuf_cursor_1049() {
    round_trip(1049, true);
}
fn decrqm_dec_bracketed_paste_2004() {
    round_trip(2004, true);
}

/// Mode 2026 is recognized (answers 2 while no synchronized update is open). Queries inside an
/// open update are the Sync area's business.
fn decrqm_dec_sync_2026_recognized() {
    let mut t = Vt::new();
    assert_eq!(t.decrqm(2026, true), 2);
}

fn decrqm_dec_grapheme_2027() {
    let mut t = Vt::new();
    let v = t.decrqm(2027, true);
    assert!(v == 0 || v == 3, "?2027 answered {v}");
    assert_eq!(v, 0);
}

fn decrqm_dec_unknown_mode() {
    let mut t = Vt::new();
    assert_eq!(t.decrqm(9999, true), 0);
    t.w(decset(9999));
    assert_eq!(t.decrqm(9999, true), 0);
}

/// Power-on state (xterm defaults): wrap and cursor on, everything else reset.
fn decrqm_initial_state() {
    let mut t = Vt::new();
    for (m, want) in [
        (DECCKM, 2),
        (DECOM, 2),
        (DECAWM, 1),
        (DECTCEM, 1),
        (1000, 2),
        (1002, 2),
        (1003, 2),
        (1004, 2),
        (1005, 2),
        (1006, 2),
        (1049, 2),
        (2004, 2),
    ] {
        assert_eq!(t.decrqm(m, true), want, "?{m}");
    }
    assert_eq!(t.decrqm(IRM, false), 2, "IRM");
    assert_eq!(t.decrqm(LNM, false), 2, "LNM");
}

fn decrqm_initial_alternate_scroll_on() {
    let mut t = Vt::new();
    assert_eq!(t.decrqm(1007, true), 1);
}

fn decrqm_initial_urgency_on() {
    let mut t = Vt::new();
    assert_eq!(t.decrqm(1042, true), 1);
}

/// xterm keeps one mouse-tracking mode: setting 1002 turns 1000 off, and so on.
fn decrqm_mouse_tracking_modes_are_exclusive() {
    let mut t = Vt::new();
    t.w(decset(1000));
    assert_eq!(t.decrqm(1000, true), 1);
    t.w(decset(1002));
    assert_eq!(t.decrqm(1000, true), 2);
    assert_eq!(t.decrqm(1002, true), 1);
    t.w(decset(1003));
    assert_eq!(t.decrqm(1002, true), 2);
    assert_eq!(t.decrqm(1003, true), 1);
}

/// xterm keeps one extended coordinate encoding: 1006 replaces 1005 and back.
fn decrqm_mouse_encodings_are_exclusive() {
    let mut t = Vt::new();
    t.w(decset(1005)).w(decset(1006));
    assert_eq!(t.decrqm(1005, true), 2);
    assert_eq!(t.decrqm(1006, true), 1);
    t.w(decset(1005));
    assert_eq!(t.decrqm(1005, true), 1);
    assert_eq!(t.decrqm(1006, true), 2);
}

fn decrqm_1049_reflects_alt_screen() {
    let mut t = Vt::new();
    t.w(decset(1049));
    assert!(t.t.modes().alt_screen);
    assert_eq!(t.decrqm(1049, true), 1);
    t.w(decreset(1049));
    assert!(!t.t.modes().alt_screen);
    assert_eq!(t.decrqm(1049, true), 2);
}

fn decrqm_multiple_queries_answer_in_order() {
    let mut t = Vt::new();
    t.w(sm(IRM));
    let r = t.query("\x1b[4$p\x1b[?7$p\x1b[?9999$p\x1b[20$p");
    assert_eq!(r, "\x1b[4;1$y\x1b[?7;1$y\x1b[?9999;0$y\x1b[20;2$y");
}
