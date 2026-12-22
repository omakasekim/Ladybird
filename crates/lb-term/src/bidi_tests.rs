//! Bidi display order (bidi.rs) and the widths/clusters of RTL and Indic/Thai text.
use super::*;
use crate::bidi::{BidiMode, box_mirrored};

fn term(cols: u16, bytes: &str) -> Terminal {
    let mut t = Terminal::new(cols, 3, 0);
    t.feed(bytes.as_bytes());
    t
}

/// Row 0 as drawn: the visual string (spacers skipped, mirrored glyphs applied).
fn visual(t: &Terminal) -> String {
    let cells: Vec<CellView> = t.row(0).collect();
    let Some(l) = t.row_layout(0) else {
        return cells
            .iter()
            .filter(|c| !c.is_spacer())
            .map(|c| if c.c == '\0' { ' ' } else { c.c })
            .collect::<String>()
            .trim_end()
            .to_owned();
    };
    let mut s = String::new();
    for v in 0..l.len() {
        let col = l.logical(v);
        let c = cells[col];
        if c.is_spacer() {
            continue;
        }
        let ch = if c.c == '\0' { ' ' } else { c.c };
        s.push(l.display_char(col, ch));
    }
    s.trim_end().to_owned()
}

fn replies(t: &mut Terminal, bytes: &[u8]) -> String {
    let mut out = String::new();
    for e in t.feed(bytes) {
        if let TermEvent::Reply(r) = e {
            out.push_str(&String::from_utf8_lossy(&r));
        }
    }
    out
}

#[test]
fn latin_rows_skip_the_bidi_pass() {
    let t = term(20, "hello, world 123 ()");
    assert!(!bidi::row_needs_bidi(t.row_cells(0), &t.bidi_mode()));
    assert_eq!(t.row_layout(0), None);
}

#[test]
fn hebrew_run_is_reversed_inside_ltr_text() {
    let t = term(20, "abc \u{5d0}\u{5d1}\u{5d2} def");
    assert_eq!(visual(&t), "abc \u{5d2}\u{5d1}\u{5d0} def");
    let l = t.row_layout(0).expect("layout");
    // Logical col 4 (alef) is drawn at visual col 6; the grid itself is untouched.
    assert_eq!(l.visual(4), 6);
    assert_eq!(l.logical(6), 4);
    assert!(l.is_rtl(4) && !l.is_rtl(0));
    assert!(!l.para_rtl);
    assert_eq!(t.row(0).nth(4).unwrap().c, '\u{5d0}');
}

#[test]
fn numbers_keep_their_order_inside_rtl_text() {
    // "שלום 123 עולם": the digits stay left-to-right, the words swap.
    let t = term(
        30,
        "\u{5e9}\u{5dc}\u{5d5}\u{5dd} 123 \u{5e2}\u{5d5}\u{5dc}\u{5dd}",
    );
    assert_eq!(
        visual(&t),
        "\u{5dd}\u{5dc}\u{5d5}\u{5e2} 123 \u{5dd}\u{5d5}\u{5dc}\u{5e9}"
    );
}

#[test]
fn arabic_with_arabic_indic_and_european_digits() {
    // "رقم ٤٢ and 42": AN and EN keep their internal order.
    let t = term(30, "\u{631}\u{642}\u{645} \u{664}\u{662} and 42");
    assert_eq!(visual(&t), "\u{664}\u{662} \u{645}\u{642}\u{631} and 42");
}

#[test]
fn brackets_mirror_in_rtl_runs() {
    let t = term(20, "\u{5d0}(\u{5d1})");
    // Logical "א(ב)" reads right to left: visual ")ב(א" with mirrored glyphs "(ב)א".
    assert_eq!(visual(&t), "(\u{5d1})\u{5d0}");
}

#[test]
fn explicit_mode_turns_reordering_off_and_reports() {
    let mut t = term(20, "");
    assert_eq!(replies(&mut t, b"\x1b[8$p"), "\x1b[8;1$y");
    t.feed("\x1b[8l\u{5d0}\u{5d1}".as_bytes());
    assert!(t.bidi_mode().explicit);
    assert_eq!(t.row_layout(0), None);
    assert_eq!(replies(&mut t, b"\x1b[8$p"), "\x1b[8;2$y");
    t.feed(b"\x1b[8h");
    assert!(t.row_layout(0).is_some());
    // RIS restores the default (implicit).
    t.feed(b"\x1b[8l\x1bc");
    assert_eq!(t.bidi_mode(), BidiMode::default());
}

#[test]
fn scp_rtl_paragraph_right_aligns_latin() {
    let t = term(10, "\x1b[2 kabc");
    assert!(t.bidi_mode().rtl);
    let l = t.row_layout(0).expect("layout");
    assert!(l.para_rtl);
    // Seven blank cells on the left, then "abc" left to right.
    let vis: Vec<usize> = (0..10).map(|v| l.logical(v)).collect();
    assert_eq!(vis, [9, 8, 7, 6, 5, 4, 3, 0, 1, 2]);
    let t = term(10, "\x1b[2 k\x1b[1 kabc");
    assert_eq!(t.row_layout(0), None);
}

#[test]
fn autodetect_takes_the_first_strong_char() {
    let mut t = term(12, "");
    assert_eq!(replies(&mut t, b"\x1b[?2501$p"), "\x1b[?2501;2$y");
    t.feed("\x1b[?2501h\u{5d0}\u{5d1} ab".as_bytes());
    assert_eq!(replies(&mut t, b"\x1b[?2501$p"), "\x1b[?2501;1$y");
    let l = t.row_layout(0).expect("layout");
    assert!(l.para_rtl);
    // RTL paragraph: "ab" sits left of the Hebrew, everything right-aligned.
    let s: String = (0..12)
        .map(|v| t.row(0).nth(l.logical(v)).unwrap().c)
        .map(|c| if c == '\0' { ' ' } else { c })
        .collect();
    assert_eq!(s, "       ab \u{5d1}\u{5d0}");
}

#[test]
fn box_drawing_mirrors_only_with_2500() {
    let t = term(10, "\x1b[2 k\u{250c}\u{2500}\u{2510}");
    let l = t.row_layout(0).unwrap();
    assert_eq!(l.display_char(0, '\u{250c}'), '\u{250c}', "off by default");
    let t = term(10, "\x1b[2 k\x1b[?2500h\u{250c}\u{2500}\u{2510}");
    let l = t.row_layout(0).unwrap();
    // Box chars are neutral: in an RTL paragraph they take the paragraph's (odd) level.
    assert!(l.is_rtl(0));
    assert_eq!(l.display_char(0, '\u{250c}'), '\u{2510}');
    assert_eq!(box_mirrored('\u{2514}'), Some('\u{2518}'));
    assert_eq!(box_mirrored('a'), None);
}

#[test]
fn wide_chars_move_as_one_unit() {
    // An RTL paragraph with CJK (strong L): the pair stays base-then-spacer.
    let t = term(8, "\x1b[2 k\u{65e5}\u{672c}");
    let l = t.row_layout(0).unwrap();
    let v0 = l.visual(0);
    assert_eq!(l.visual(1), v0 + 1, "spacer right after its wide char");
    assert_eq!(l.visual(2), v0 + 2);
    assert_eq!(l.visual(3), v0 + 3);
    assert_eq!(v0, 4, "right-aligned");
}

#[test]
fn bidi_controls_in_zero_width_lists_count() {
    // RLO (U+202E) after "a" (zero-width, kept in a's cell) forces "bc" right to left.
    let t = term(10, "a\u{202e}bc");
    let l = t.row_layout(0).expect("layout");
    assert_eq!(l.logical(1), 2);
    assert_eq!(l.logical(2), 1);
}

#[test]
fn snapshot_keeps_bidi_modes() {
    let mut t = term(10, "\x1b[8l\x1b[2 k\x1b[?2500h\x1b[?2501hx");
    let snap = t.snapshot();
    let mut u = Terminal::new(10, 3, 0);
    u.feed(&snap);
    assert_eq!(u.bidi_mode(), t.bidi_mode());
    assert_eq!(
        u.bidi_mode(),
        BidiMode {
            explicit: true,
            rtl: true,
            autodetect: true,
            box_mirror: true
        }
    );
}

/// Zero-width marks of these scripts join the previous cell; spacing marks (wcwidth 1) get
/// their own cell, so cursor positions match what readline, vim and zsh compute.
#[test]
fn rtl_and_indic_marks_follow_wcwidth() {
    fn cells(s: &str) -> Vec<(char, Vec<char>)> {
        let t = term(20, s);
        let n = t.row(0).filter(|c| c.c != '\0' && c.c != ' ').count();
        (0..n)
            .map(|i| {
                let c = t.row(0).nth(i).unwrap().c;
                let zw = t.cell_extra(0, i).map(|e| e.zerowidth).unwrap_or_default();
                (c, zw)
            })
            .collect()
    }
    // Hebrew shin + qamats + shin dot.
    assert_eq!(
        cells("\u{5e9}\u{5b8}\u{5c1}"),
        [('\u{5e9}', vec!['\u{5b8}', '\u{5c1}'])]
    );
    // Arabic beh + fatha + shadda, then alef.
    assert_eq!(
        cells("\u{628}\u{64e}\u{651}\u{627}"),
        [('\u{628}', vec!['\u{64e}', '\u{651}']), ('\u{627}', vec![])]
    );
    // Devanagari "क्षि": virama joins KA; SSA and the vowel sign I (Mc, width 1) are cells.
    assert_eq!(
        cells("\u{915}\u{94d}\u{937}\u{93f}"),
        [
            ('\u{915}', vec!['\u{94d}']),
            ('\u{937}', vec![]),
            ('\u{93f}', vec![])
        ]
    );
    // Thai "น้ำ": MAI THO joins NO NU; SARA AM is a cell.
    assert_eq!(
        cells("\u{e19}\u{e49}\u{e33}"),
        [('\u{e19}', vec!['\u{e49}']), ('\u{e33}', vec![])]
    );
    // ZWJ/ZWNJ inside Arabic stay zero-width.
    assert_eq!(
        cells("\u{644}\u{200d}\u{627}"),
        [('\u{644}', vec!['\u{200d}']), ('\u{627}', vec![])]
    );
}
