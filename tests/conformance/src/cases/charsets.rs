//! Character sets: SCS designations (`ESC ( ) * +` + final), locking shifts SI/SO (LS0/LS1),
//! LS2/LS3 (`ESC n` / `ESC o`), single shifts SS2/SS3 (`ESC N` / `ESC O`), the GR shifts
//! LS1R/LS2R/LS3R (`ESC ~ } |`), the DEC special graphics table, and charset state across
//! DECSC/DECRC, DECSTR and RIS.
//!
//! esctest has no SCS tests; these follow xterm's ctlseqs and its DEC graphics -> Unicode map.
//! National replacement sets and the 96-character sets are not implemented: designating one is
//! ignored, so text keeps printing as ASCII.

use crate::case;
use crate::esc::*;
use crate::suite::{Case, Expect::*};
use crate::vt::Vt;

pub fn cases() -> Vec<Case> {
    vec![
        // ---- DEC special graphics ----------------------------------------------------------
        case!(Charsets, Pass, scs_dec_graphics_full_table),
        case!(Charsets, Pass, scs_dec_graphics_line_drawing),
        case!(Charsets, Pass, scs_dec_graphics_scan_lines),
        case!(Charsets, Pass, scs_dec_graphics_control_pictures),
        case!(Charsets, Pass, scs_dec_graphics_symbols),
        case!(Charsets, Pass, scs_dec_graphics_blank),
        case!(Charsets, Pass, scs_dec_graphics_leaves_other_ascii),
        case!(Charsets, Pass, scs_dec_graphics_leaves_non_ascii),
        case!(Charsets, Pass, scs_dec_graphics_with_rep),
        case!(Charsets, Pass, scs_dec_graphics_box),
        // ---- designation and locking shifts ------------------------------------------------
        case!(Charsets, Pass, scs_g0_back_to_ascii),
        case!(Charsets, Pass, scs_g1_with_so_si),
        case!(Charsets, Pass, scs_so_with_ascii_g1),
        case!(Charsets, Pass, scs_designate_active_set_takes_effect_now),
        case!(Charsets, Pass, scs_designate_inactive_set_waits_for_shift),
        case!(Charsets, Pass, scs_g2_designation_not_invoked),
        case!(Charsets, Pass, scs_g3_designation_not_invoked),
        case!(Charsets, Pass, scs_ls2_invokes_g2),
        case!(Charsets, Pass, scs_ls3_invokes_g3),
        case!(Charsets, Pass, scs_si_returns_from_ls2),
        case!(Charsets, Pass, scs_ss2_shifts_one_char),
        case!(Charsets, Pass, scs_ss3_shifts_one_char),
        case!(
            Charsets,
            Unsupported(
                "GR shifts LS1R/LS2R/LS3R (ESC ~ } |) mean nothing for UTF-8 input: ignored, GL is unaffected"
            ),
            scs_gr_shifts_leave_gl_alone
        ),
        case!(Charsets, Pass, scs_multibyte_designation_ignored),
        // ---- other sets ---------------------------------------------------------------------
        case!(Charsets, Pass, scs_uk_nrcs),
        case!(Charsets, Pass, scs_national_sets_need_decnrcm),
        case!(
            Charsets,
            Unsupported(
                "the Hebrew, Greek, Turkish, Russian and SCS national sets are not implemented: designations are ignored"
            ),
            scs_other_scripts_are_ignored
        ),
        case!(Charsets, Pass, scs_national_sets_with_decnrcm),
        case!(
            Charsets,
            Unsupported(
                "DEC supplemental, technical and ISO Latin-1 supplemental sets (ESC ( <, ESC ( >, ESC ( % 5, ESC - A) are not implemented"
            ),
            scs_supplemental_sets_fall_back_to_ascii
        ),
        case!(
            Charsets,
            Unsupported(
                "96-character sets (ESC - . /) are not implemented: designations are ignored"
            ),
            scs_96_char_sets_ignored
        ),
        case!(
            Charsets,
            Unsupported("the VT100 alternate ROM sets (ESC ( 1 / ESC ( 2) are not implemented"),
            scs_alternate_rom_ignored
        ),
        // ---- save / reset ------------------------------------------------------------------
        case!(Charsets, Pass, scs_decsc_saves_designations),
        case!(Charsets, Pass, scs_decsc_saves_g1_g2_g3),
        case!(Charsets, Pass, scs_decsc_saves_shift_state),
        case!(Charsets, Pass, scs_decrc_without_save_resets_charsets),
        case!(Charsets, Pass, scs_ris_resets_designations),
        case!(Charsets, Pass, scs_ris_resets_shift),
        case!(Charsets, Pass, scs_decstr_resets_designations),
        case!(Charsets, Pass, scs_decstr_resets_shift),
        case!(Charsets, Pass, scs_alt_screen_1049_keeps_charsets),
    ]
}

// ---- helpers ------------------------------------------------------------------------------

const G0_DEC: &str = "\x1b(0";
const G0_ASCII: &str = "\x1b(B";
const G1_DEC: &str = "\x1b)0";
const G2_DEC: &str = "\x1b*0";
const G3_DEC: &str = "\x1b+0";
const LS2: &str = "\x1bn";
const LS3: &str = "\x1bo";
const SS2: &str = "\x1bN";
const SS3: &str = "\x1bO";

/// xterm's DEC special graphics -> Unicode table, 0x5f..=0x7e.
const DEC_GRAPHICS: [(char, char); 32] = [
    ('_', ' '),
    ('`', '\u{25c6}'),
    ('a', '\u{2592}'),
    ('b', '\u{2409}'),
    ('c', '\u{240c}'),
    ('d', '\u{240d}'),
    ('e', '\u{240a}'),
    ('f', '\u{00b0}'),
    ('g', '\u{00b1}'),
    ('h', '\u{2424}'),
    ('i', '\u{240b}'),
    ('j', '\u{2518}'),
    ('k', '\u{2510}'),
    ('l', '\u{250c}'),
    ('m', '\u{2514}'),
    ('n', '\u{253c}'),
    ('o', '\u{23ba}'),
    ('p', '\u{23bb}'),
    ('q', '\u{2500}'),
    ('r', '\u{23bc}'),
    ('s', '\u{23bd}'),
    ('t', '\u{251c}'),
    ('u', '\u{2524}'),
    ('v', '\u{2534}'),
    ('w', '\u{252c}'),
    ('x', '\u{2502}'),
    ('y', '\u{2264}'),
    ('z', '\u{2265}'),
    ('{', '\u{03c0}'),
    ('|', '\u{2260}'),
    ('}', '\u{00a3}'),
    ('~', '\u{00b7}'),
];

fn dec(c: char) -> char {
    DEC_GRAPHICS
        .iter()
        .find(|(k, _)| *k == c)
        .map(|(_, v)| *v)
        .unwrap_or(c)
}

/// Print `s` at the start of a fresh row 1 after `setup`, return what landed there.
fn printed(setup: &str, s: &str) -> String {
    let mut t = Vt::new();
    t.w(setup).w(s);
    t.rect(1, 1, s.chars().count(), 1).remove(0)
}

#[track_caller]
fn assert_dec(input: &str) {
    let want: String = input.chars().map(dec).collect();
    assert_eq!(printed(G0_DEC, input), want, "DEC graphics for {input:?}");
}

// ---- DEC special graphics -------------------------------------------------------------------

fn scs_dec_graphics_full_table() {
    let input: String = DEC_GRAPHICS.iter().map(|(k, _)| *k).collect();
    let want: String = DEC_GRAPHICS.iter().map(|(_, v)| *v).collect();
    assert_eq!(printed(G0_DEC, &input), want);
}

fn scs_dec_graphics_line_drawing() {
    assert_dec("jklmntuvwx");
    assert_eq!(printed(G0_DEC, "lqk"), "┌─┐");
    assert_eq!(printed(G0_DEC, "mqj"), "└─┘");
    assert_eq!(printed(G0_DEC, "tnu"), "├┼┤");
    assert_eq!(printed(G0_DEC, "wvx"), "┬┴│");
}

fn scs_dec_graphics_scan_lines() {
    assert_eq!(printed(G0_DEC, "opqrs"), "⎺⎻─⎼⎽");
}

fn scs_dec_graphics_control_pictures() {
    assert_eq!(
        printed(G0_DEC, "bcdehi"),
        "\u{2409}\u{240c}\u{240d}\u{240a}\u{2424}\u{240b}"
    );
}

fn scs_dec_graphics_symbols() {
    assert_eq!(printed(G0_DEC, "`afgyz{|}~"), "◆▒°±≤≥π≠£·");
}

/// 0x5f is a blank in DEC graphics.
fn scs_dec_graphics_blank() {
    assert_eq!(printed(G0_DEC, "a_a"), "▒ ▒");
}

/// Only 0x5f..0x7e are remapped.
fn scs_dec_graphics_leaves_other_ascii() {
    let s = " !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^";
    assert_eq!(printed(G0_DEC, s), s);
}

fn scs_dec_graphics_leaves_non_ascii() {
    assert_eq!(printed(G0_DEC, "é─ñq"), "é─ñ─");
}

/// REP repeats the mapped glyph.
fn scs_dec_graphics_with_rep() {
    let mut t = Vt::new();
    t.w(G0_DEC).w("q").w(rep(4));
    t.assert_rect(1, 1, 5, 1, &["─────"]);
}

fn scs_dec_graphics_box() {
    let mut t = Vt::new();
    t.w(G0_DEC)
        .w("lqqk\r\nx  x\r\nmqqj")
        .w(G0_ASCII)
        .w("\r\nok");
    t.assert_screen(&["┌──┐", "│  │", "└──┘", "ok"]);
}

// ---- designation and locking shifts ---------------------------------------------------------

fn scs_g0_back_to_ascii() {
    let mut t = Vt::new();
    t.w(G0_DEC).w("q").w(G0_ASCII).w("q");
    t.assert_rect(1, 1, 2, 1, &["─q"]);
}

fn scs_g1_with_so_si() {
    let mut t = Vt::new();
    t.w(G1_DEC).w("q").w(SO).w("q").w(SI).w("q");
    t.assert_rect(1, 1, 3, 1, &["q─q"]);
}

fn scs_so_with_ascii_g1() {
    let mut t = Vt::new();
    t.w(SO).w("qx").w(SI).w("qx");
    t.assert_rect(1, 1, 4, 1, &["qxqx"]);
}

/// Designating the set that is invoked into GL changes the next character at once.
fn scs_designate_active_set_takes_effect_now() {
    let mut t = Vt::new();
    t.w(SO).w("q").w(G1_DEC).w("q");
    t.assert_rect(1, 1, 2, 1, &["q─"]);
}

fn scs_designate_inactive_set_waits_for_shift() {
    let mut t = Vt::new();
    t.w(G1_DEC).w(G2_DEC).w(G3_DEC).w("q");
    t.assert_rect(1, 1, 1, 1, &["q"]);
}

fn scs_g2_designation_not_invoked() {
    assert_eq!(printed(G2_DEC, "qx"), "qx");
}

fn scs_g3_designation_not_invoked() {
    assert_eq!(printed(G3_DEC, "qx"), "qx");
}

fn scs_ls2_invokes_g2() {
    assert_eq!(printed(&format!("{G2_DEC}{LS2}"), "qx"), "─│");
}

fn scs_ls3_invokes_g3() {
    assert_eq!(printed(&format!("{G3_DEC}{LS3}"), "qx"), "─│");
}

/// SI after LS2 goes back to G0 (whether or not LS2 took effect).
fn scs_si_returns_from_ls2() {
    let mut t = Vt::new();
    t.w(G2_DEC).w(LS2).w(SI).w("q");
    t.assert_rect(1, 1, 1, 1, &["q"]);
}

/// A single shift maps only the next character.
fn scs_ss2_shifts_one_char() {
    let mut t = Vt::new();
    t.w(G2_DEC).w(SS2).w("qq");
    t.assert_rect(1, 1, 2, 1, &["─q"]);
}

fn scs_ss3_shifts_one_char() {
    let mut t = Vt::new();
    t.w(G3_DEC).w(SS3).w("xx");
    t.assert_rect(1, 1, 2, 1, &["│x"]);
}

fn scs_gr_shifts_leave_gl_alone() {
    let mut t = Vt::new();
    t.w(G1_DEC).w(G2_DEC).w(G3_DEC);
    t.w("\x1b~")
        .w("q")
        .w("\x1b}")
        .w("q")
        .w("\x1b|")
        .w("q")
        .w("é");
    t.assert_rect(1, 1, 4, 1, &["qqqé"]);
}

/// ISO 2022 multibyte designations (`ESC $ B`, `ESC $ ( C`) are ignored, not taken as `ESC ( B`.
fn scs_multibyte_designation_ignored() {
    let mut t = Vt::new();
    t.w(G0_DEC)
        .w("\x1b$B")
        .w("q")
        .w("\x1b$(C")
        .w("q")
        .w("\x1b$)A")
        .w("q");
    t.assert_rect(1, 1, 3, 1, &["───"]);
    t.assert_cursor(4, 1);
}

// ---- other sets ------------------------------------------------------------------------------

fn scs_uk_nrcs() {
    assert_eq!(printed("\x1b(A", "#q£"), "£q£");
    assert_eq!(printed("\x1b)A\x0e", "#"), "£");
}

/// The NRCS finals xterm accepts (VT220+): 4 Dutch, 5/C Finnish, R/f French, Q/9 French
/// Canadian, K German, Y Italian, `/E/6 Norwegian/Danish, %6 Portuguese, Z Spanish, 7/H
/// Swedish, = Swiss.
const NRCS: [&str; 17] = [
    "4", "5", "C", "R", "f", "Q", "9", "K", "Y", "`", "E", "6", "%6", "Z", "7", "H", "=",
];

/// Characters an NRCS would replace.
const NRCS_POSITIONS: &str = "#@[\\]^_`{|}~";

fn scs_other_scripts_are_ignored() {
    for f in ["%=", "\">", "%2", "&5", "%3"] {
        let mut t = Vt::new();
        t.w(decset(42)).w(format!("\x1b({f}")).w("a[~");
        t.assert_rect(1, 1, 3, 1, &["a[~"]);
    }
}

/// Without DECNRCM (mode 42) they are ASCII.
fn scs_national_sets_need_decnrcm() {
    for f in NRCS {
        for g in ["(", ")", "*", "+"] {
            let mut t = Vt::new();
            t.w(format!("\x1b{g}{f}"))
                .w(SO)
                .w(SI)
                .w(NRCS_POSITIONS)
                .w("ok");
            let n = NRCS_POSITIONS.len() + 2;
            assert_eq!(
                t.rect(1, 1, n, 1).remove(0),
                format!("{NRCS_POSITIONS}ok"),
                "ESC {g} {f}"
            );
            t.assert_cursor(n + 1, 1);
        }
    }
}

/// The tables of the VT220 and VT320 manuals, in the order of [`NRCS_POSITIONS`].
fn scs_national_sets_with_decnrcm() {
    for (finals, want) in [
        (&["4"][..], "£¾ĳ½|^_`¨ƒ¼´"),
        (&["5", "C"], "#@ÄÖÅÜ_éäöåü"),
        (&["R", "f"], "£à°ç§^_`éùè¨"),
        (&["Q", "9"], "#àâçêî_ôéùèû"),
        (&["K"], "#§ÄÖÜ^_`äöüß"),
        (&["Y"], "£§°çé^_ùàòèì"),
        (&["`", "E", "6"], "#ÄÆØÅÜ_äæøåü"),
        (&["%6"], "#@ÃÇÕ^_`ãçõ~"),
        (&["Z"], "£§¡Ñ¿^_`°ñç~"),
        (&["7", "H"], "#ÉÄÖÅÜ_éäöåü"),
        (&["="], "ùàéçêîèôäöüû"),
    ] {
        for f in finals {
            let mut t = Vt::new();
            t.w(decset(42)).w(format!("\x1b({f}")).w(NRCS_POSITIONS);
            let n = NRCS_POSITIONS.len();
            assert_eq!(t.rect(1, 1, n, 1).remove(0), want, "ESC ( {f}");
        }
    }
}

fn scs_supplemental_sets_fall_back_to_ascii() {
    for d in [
        "\x1b(<", "\x1b(>", "\x1b(%5", "\x1b)%5", "\x1b(\"?", "\x1b(\"4", "\x1b(%0",
    ] {
        assert_eq!(printed(d, "aq~{"), "aq~{", "{d:?}");
    }
}

fn scs_96_char_sets_ignored() {
    for d in [
        "\x1b-A", "\x1b.A", "\x1b/A", "\x1b-B", "\x1b-F", "\x1b-H", "\x1b-L", "\x1b-M",
    ] {
        assert_eq!(printed(&format!("{d}\x0e"), "aq~"), "aq~", "{d:?}");
        assert_eq!(printed(d, "aq~"), "aq~", "{d:?}");
    }
}

fn scs_alternate_rom_ignored() {
    assert_eq!(printed("\x1b(1", "aq"), "aq");
    assert_eq!(printed("\x1b(2", "aq"), "aq");
}

// ---- save / reset ---------------------------------------------------------------------------

fn scs_decsc_saves_designations() {
    let mut t = Vt::new();
    t.w(G0_DEC)
        .w(DECSC)
        .w(G0_ASCII)
        .w("q")
        .w(DECRC)
        .w(cup(2, 1))
        .w("q");
    t.assert_rect(1, 1, 2, 1, &["q─"]);
}

fn scs_decsc_saves_g1_g2_g3() {
    let mut t = Vt::new();
    t.w(G1_DEC).w(DECSC).w("\x1b)B").w(DECRC).w(SO).w("q").w(SI);
    t.assert_rect(1, 1, 1, 1, &["─"]);
}

/// DECSC saves which set is invoked into GL too.
fn scs_decsc_saves_shift_state() {
    let mut t = Vt::new();
    t.w(G1_DEC).w(SO).w(DECSC).w(SI).w(DECRC).w("q");
    t.assert_rect(1, 1, 1, 1, &["─"]);
}

/// DECRC with nothing saved restores the power-on state: ASCII in G0.
fn scs_decrc_without_save_resets_charsets() {
    let mut t = Vt::new();
    t.w(G0_DEC).w(DECRC).w("q");
    t.assert_rect(1, 1, 1, 1, &["q"]);
}

fn scs_ris_resets_designations() {
    let mut t = Vt::new();
    t.w(G0_DEC).w(G1_DEC).w(RIS).w("q").w(SO).w("q").w(SI);
    t.assert_rect(1, 1, 2, 1, &["qq"]);
}

fn scs_ris_resets_shift() {
    let mut t = Vt::new();
    t.w(G1_DEC).w(SO).w(RIS).w(G1_DEC).w("q");
    t.assert_rect(1, 1, 1, 1, &["q"]);
}

fn scs_decstr_resets_designations() {
    let mut t = Vt::new();
    t.w(G0_DEC).w(DECSTR).w("q");
    t.assert_rect(1, 1, 1, 1, &["q"]);
}

fn scs_decstr_resets_shift() {
    let mut t = Vt::new();
    t.w(G1_DEC).w(SO).w(DECSTR).w(G1_DEC).w("q");
    t.assert_rect(1, 1, 1, 1, &["q"]);
}

/// Mode 1049 saves and restores the cursor, charsets included.
fn scs_alt_screen_1049_keeps_charsets() {
    let mut t = Vt::new();
    t.w(G0_DEC)
        .w(decset(1049))
        .w(G0_ASCII)
        .w(decreset(1049))
        .w("q");
    t.assert_rect(1, 1, 1, 1, &["─"]);
}
