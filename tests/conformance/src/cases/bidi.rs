//! Bidi control sequences and right-to-left / complex-script text in the grid (bidi agent;
//! docs/bidi.md). xterm has no bidi support, so these follow the Terminal WG recommendation
//! "BiDi in Terminal Emulators" (Policy) and wcwidth (Pass). Display reordering itself is
//! render-time only and tested in lb_term (bidi_tests.rs) and lb_gui (render/bidi_tests.rs).

use crate::case;
use crate::suite::{Case, Expect::*};
use crate::vt::Vt;

const WG: &str = "Terminal WG BiDi recommendation; xterm has no bidi modes";

pub fn cases() -> Vec<Case> {
    vec![
        case!(Decrqm, Policy(WG), bidi_bdsm_defaults_to_implicit),
        case!(Modes, Policy(WG), bidi_bdsm_reset_is_explicit_mode),
        case!(Decrqm, Policy(WG), bidi_decset_2500_2501_report),
        case!(Modes, Policy(WG), bidi_scp_keeps_the_grid_logical),
        case!(Modes, Policy(WG), bidi_ris_resets_bidi_modes),
        case!(Width, Pass, bidi_hebrew_letters_fill_cells_in_logical_order),
        case!(Width, Pass, bidi_arabic_harakat_join_their_letter),
        case!(Width, Pass, bidi_devanagari_spacing_vowel_takes_a_cell),
        case!(Width, Pass, bidi_thai_marks_join_sara_am_takes_a_cell),
    ]
}

fn bidi_bdsm_defaults_to_implicit() {
    let mut t = Vt::new();
    assert_eq!(t.decrqm(8, false), 1);
}

fn bidi_bdsm_reset_is_explicit_mode() {
    let mut t = Vt::new();
    t.w("\x1b[8l");
    assert_eq!(t.decrqm(8, false), 2);
    t.w("\x1b[8h");
    assert_eq!(t.decrqm(8, false), 1);
}

fn bidi_decset_2500_2501_report() {
    let mut t = Vt::new();
    assert_eq!(t.decrqm(2500, true), 2);
    assert_eq!(t.decrqm(2501, true), 2);
    t.w("\x1b[?2500h\x1b[?2501h");
    assert_eq!(t.decrqm(2500, true), 1);
    assert_eq!(t.decrqm(2501, true), 1);
}

/// SCP RTL changes display only: text and the cursor stay where a left-to-right terminal puts
/// them, so CPR and the grid are unchanged.
fn bidi_scp_keeps_the_grid_logical() {
    let mut t = Vt::new();
    t.w("\x1b[2 kabc");
    assert_eq!(t.line(1).trim_end(), "abc");
    t.assert_cursor(4, 1);
    t.w("\x1b[0 k");
}

fn bidi_ris_resets_bidi_modes() {
    let mut t = Vt::new();
    t.w("\x1b[8l\x1b[2 k\x1b[?2500h\x1b[?2501h\x1bc");
    assert_eq!(t.decrqm(8, false), 1);
    assert_eq!(t.decrqm(2500, true), 2);
    assert_eq!(t.decrqm(2501, true), 2);
}

fn bidi_hebrew_letters_fill_cells_in_logical_order() {
    let mut t = Vt::new();
    t.w("\u{5e9}\u{5dc}\u{5d5}\u{5dd} 12");
    assert_eq!(t.line(1).trim_end(), "\u{5e9}\u{5dc}\u{5d5}\u{5dd} 12");
    assert_eq!(t.ch(1, 1), '\u{5e9}');
    t.assert_cursor(8, 1);
}

fn bidi_arabic_harakat_join_their_letter() {
    let mut t = Vt::new();
    t.w("\u{628}\u{64e}\u{651}\u{627}");
    assert_eq!(t.ch(1, 1), '\u{628}');
    assert_eq!(t.zw(1, 1), ['\u{64e}', '\u{651}']);
    assert_eq!(t.ch(2, 1), '\u{627}');
    t.assert_cursor(3, 1);
}

/// "कि": the vowel sign I is a spacing mark (wcwidth 1), so it has its own cell; the virama
/// is zero-width.
fn bidi_devanagari_spacing_vowel_takes_a_cell() {
    let mut t = Vt::new();
    t.w("\u{915}\u{93f}\u{915}\u{94d}\u{937}");
    assert_eq!(t.ch(2, 1), '\u{93f}');
    assert_eq!(t.zw(3, 1), ['\u{94d}']);
    assert_eq!(t.ch(4, 1), '\u{937}');
    t.assert_cursor(5, 1);
}

fn bidi_thai_marks_join_sara_am_takes_a_cell() {
    let mut t = Vt::new();
    t.w("\u{e19}\u{e49}\u{e33}");
    assert_eq!(t.zw(1, 1), ['\u{e49}']);
    assert_eq!(t.ch(2, 1), '\u{e33}');
    t.assert_cursor(3, 1);
}
