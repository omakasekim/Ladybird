//! Character width and grapheme clusters. Widths come from `unicode-width` (Unicode 18 tables,
//! a superset of Unicode 16: East Asian Width plus emoji presentation); lb_term also keeps emoji
//! grapheme clusters (ZWJ sequences, VS16, skin tones, flags, keycaps, tags) in one cell
//! (`grapheme.rs`, Unicode 16 emoji-data).

use lb_term::CellFlags as F;

use crate::case;
use crate::esc::*;
use crate::suite::{Case, Expect::*};
use crate::vt::Vt;

pub fn cases() -> Vec<Case> {
    vec![
        case!(Width, Pass, width_ascii_is_one),
        case!(Width, Pass, width_cjk_is_two),
        case!(Width, Pass, width_hangul_syllables_and_jamo),
        case!(Width, Pass, width_fullwidth_forms_two),
        case!(Width, Pass, width_halfwidth_katakana_one),
        case!(Width, Pass, width_ambiguous_is_narrow),
        case!(Width, Pass, width_combining_marks_stack_on_base),
        case!(Width, Pass, width_zero_width_chars_take_no_cell),
        case!(Width, Pass, width_emoji_presentation_is_two),
        case!(Width, Pass, width_text_presentation_symbol_is_one),
        case!(Width, Pass, width_vs16_widens_to_two),
        case!(Width, Pass, width_vs15_keeps_text_width),
        case!(Width, Pass, width_zwj_family_is_one_cluster),
        case!(Width, Pass, width_skin_tone_joins_base),
        case!(Width, Pass, width_flag_pairs_are_clusters),
        case!(Width, Pass, width_keycap_sequence),
        case!(Width, Pass, width_tag_sequence_flag),
        case!(Width, Pass, width_unicode16_emoji_are_wide),
        case!(Width, Pass, width_unicode15_emoji_are_wide),
        case!(Width, Pass, width_wide_char_wraps_at_last_column),
        case!(Width, Pass, width_wide_char_no_wrap_mode_stays),
        case!(Width, Pass, width_overwrite_half_of_wide_clears_it),
        case!(Width, Pass, width_cursor_advances_by_width),
        case!(Width, Pass, width_cluster_at_last_column_wraps),
        case!(Width, Pass, width_private_use_is_narrow),
        case!(Width, Pass, width_del_prints_nothing),
        case!(
            Width,
            Unsupported(
                "mode 2027 (grapheme cluster mode) is not recognized: emoji clusters are always on, other scripts use per-code-point widths"
            ),
            width_mode_2027_not_recognized
        ),
    ]
}

/// Print `s` at (1,1) on a cleared line; the cursor advance in cells.
fn advance(t: &mut Vt, s: &str) -> usize {
    t.w(cup(1, 1)).w(el(2)).w(s);
    t.cursor().0 - 1
}

fn width_ascii_is_one() {
    let mut t = Vt::new();
    assert_eq!(advance(&mut t, "abc"), 3);
}

fn width_cjk_is_two() {
    let mut t = Vt::new();
    assert_eq!(advance(&mut t, "中文字"), 6);
    assert!(t.flags(1, 1).contains(F::WIDE_CHAR));
    assert!(t.flags(2, 1).contains(F::WIDE_CHAR_SPACER));
}

fn width_hangul_syllables_and_jamo() {
    let mut t = Vt::new();
    assert_eq!(advance(&mut t, "한국어"), 6);
    // Conjoining jamo: leading consonant wide, vowel and final zero width.
    assert_eq!(advance(&mut t, "\u{1100}\u{1161}\u{11A8}"), 2);
}

fn width_fullwidth_forms_two() {
    let mut t = Vt::new();
    assert_eq!(advance(&mut t, "\u{FF21}\u{FF22}"), 4);
}

fn width_halfwidth_katakana_one() {
    let mut t = Vt::new();
    assert_eq!(advance(&mut t, "\u{FF76}\u{FF85}"), 2);
}

/// East Asian Ambiguous characters are narrow (the usual terminal default).
fn width_ambiguous_is_narrow() {
    let mut t = Vt::new();
    assert_eq!(advance(&mut t, "…§Ω"), 3);
}

fn width_combining_marks_stack_on_base() {
    let mut t = Vt::new();
    assert_eq!(advance(&mut t, "e\u{301}\u{323}x"), 2);
    assert_eq!(t.zw(1, 1), vec!['\u{301}', '\u{323}']);
    assert_eq!(t.ch(2, 1), 'x');
}

fn width_zero_width_chars_take_no_cell() {
    let mut t = Vt::new();
    assert_eq!(advance(&mut t, "a\u{200B}b\u{2060}c"), 3);
}

fn width_emoji_presentation_is_two() {
    let mut t = Vt::new();
    assert_eq!(advance(&mut t, "😀🚀"), 4);
}

fn width_text_presentation_symbol_is_one() {
    let mut t = Vt::new();
    // U+2764 HEAVY BLACK HEART defaults to text presentation.
    assert_eq!(advance(&mut t, "\u{2764}x"), 2);
}

fn width_vs16_widens_to_two() {
    let mut t = Vt::new();
    assert_eq!(advance(&mut t, "\u{2764}\u{FE0F}x"), 3);
    assert_eq!(t.ch(3, 1), 'x');
}

fn width_vs15_keeps_text_width() {
    let mut t = Vt::new();
    assert_eq!(advance(&mut t, "\u{2764}\u{FE0E}x"), 2);
}

fn width_zwj_family_is_one_cluster() {
    let mut t = Vt::new();
    assert_eq!(advance(&mut t, "👨\u{200D}👩\u{200D}👧x"), 3);
    assert_eq!(t.ch(1, 1), '👨');
    assert!(t.zw(1, 1).contains(&'👩'));
    assert_eq!(t.ch(3, 1), 'x');
}

fn width_skin_tone_joins_base() {
    let mut t = Vt::new();
    assert_eq!(advance(&mut t, "👍\u{1F3FD}x"), 3);
}

fn width_flag_pairs_are_clusters() {
    let mut t = Vt::new();
    assert_eq!(advance(&mut t, "🇰🇷🇺🇸x"), 5);
}

fn width_keycap_sequence() {
    let mut t = Vt::new();
    assert_eq!(advance(&mut t, "1\u{FE0F}\u{20E3}x"), 3);
}

fn width_tag_sequence_flag() {
    let mut t = Vt::new();
    let england = "🏴\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}";
    assert_eq!(advance(&mut t, &format!("{england}x")), 3);
}

/// Emoji added in Unicode 16.0 are wide.
fn width_unicode16_emoji_are_wide() {
    let mut t = Vt::new();
    for c in [
        '\u{1FAE9}',
        '\u{1FAC6}',
        '\u{1FABE}',
        '\u{1FADC}',
        '\u{1FA89}',
        '\u{1FA8F}',
        '\u{1FADF}',
    ] {
        assert_eq!(advance(&mut t, &c.to_string()), 2, "U+{:04X}", c as u32);
    }
}

fn width_unicode15_emoji_are_wide() {
    let mut t = Vt::new();
    for c in ['\u{1FAE8}', '\u{1FA77}', '\u{1FAAD}'] {
        assert_eq!(advance(&mut t, &c.to_string()), 2, "U+{:04X}", c as u32);
    }
}

fn width_wide_char_wraps_at_last_column() {
    let mut t = Vt::new();
    t.w(cup(80, 1)).w("中");
    assert!(t.flags(80, 1).contains(F::LEADING_WIDE_CHAR_SPACER));
    assert_eq!(t.ch(1, 2), '中');
    assert_eq!(t.cursor(), (3, 2));
}

fn width_wide_char_no_wrap_mode_stays() {
    let mut t = Vt::new();
    t.w(decreset(DECAWM)).w(cup(79, 1)).w("中文");
    assert_eq!(t.ch(79, 1), '中');
    assert_eq!(t.cursor().1, 1);
    assert_eq!(t.line(2).trim_end(), "");
}

fn width_overwrite_half_of_wide_clears_it() {
    let mut t = Vt::new();
    t.w("中").w(cup(2, 1)).w("x");
    assert_eq!(t.ch(1, 1), ' ', "first half blanked");
    assert_eq!(t.ch(2, 1), 'x');
    t.w(cup(1, 1)).w("文").w(cup(1, 1)).w("y");
    assert_eq!(t.ch(1, 1), 'y');
    assert_eq!(t.ch(2, 1), ' ', "spacer blanked");
}

fn width_cursor_advances_by_width() {
    let mut t = Vt::new();
    t.w("a中b");
    t.assert_cursor(5, 1);
}

fn width_cluster_at_last_column_wraps() {
    let mut t = Vt::new();
    t.w(cup(80, 1)).w("\u{2764}\u{FE0F}");
    // VS16 makes the heart wide; it no longer fits and moves to the next line.
    assert_eq!(t.ch(1, 2), '\u{2764}');
}

fn width_private_use_is_narrow() {
    let mut t = Vt::new();
    // Nerd Font icons live in the PUA: one cell.
    assert_eq!(advance(&mut t, "\u{E0B0}\u{F120}"), 2);
}

fn width_del_prints_nothing() {
    let mut t = Vt::new();
    assert_eq!(advance(&mut t, "a\u{7F}b"), 2);
}

fn width_mode_2027_not_recognized() {
    let mut t = Vt::new();
    assert_eq!(t.decrqm(2027, true), 0);
    t.w(decset(2027));
    assert_eq!(advance(&mut t, "👍\u{1F3FD}"), 2);
}
