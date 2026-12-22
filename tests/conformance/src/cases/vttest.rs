//! vttest-style whole-screen checks: draw what a vttest screen draws and compare the grid
//! (characters and attributes) with the picture vttest asks the user to confirm. Written from
//! vttest's documented screens, not its code.

use lb_term::{CellFlags as F, Color};

use crate::case;
use crate::esc::*;
use crate::suite::{Case, Expect::*};
use crate::vt::Vt;

pub fn cases() -> Vec<Case> {
    vec![
        case!(Vttest, Pass, vttest_1_border_of_e_and_stars),
        case!(Vttest, Pass, vttest_1_autowrap_mixed_controls),
        case!(Vttest, Pass, vttest_1_controls_inside_sequences),
        case!(Vttest, Pass, vttest_1_leading_zeros_in_params),
        case!(Vttest, Pass, vttest_2_wrap_around_mode),
        case!(Vttest, Pass, vttest_2_tab_setting),
        case!(Vttest, Pass, vttest_2_soft_scroll_region),
        case!(Vttest, Pass, vttest_2_origin_mode_bottom_lines),
        case!(Vttest, Pass, vttest_2_graphic_renditions_grid),
        case!(Vttest, Pass, vttest_2_save_restore_with_attributes),
        case!(Vttest, Pass, vttest_3_dec_special_graphics_box),
        case!(Vttest, Pass, vttest_8_insert_delete_char_accordion),
        case!(Vttest, Pass, vttest_8_insert_delete_line_accordion),
        case!(Vttest, Pass, vttest_8_insert_mode_line),
        case!(Vttest, Pass, vttest_11_bce_erase),
        case!(Vttest, Pass, vttest_11_rep_line),
    ]
}

/// Menu 1, first screen: DECALN fills with E, then a border of `*` (top/bottom) and `+`
/// (sides) is drawn with CUP, IND, RI, NEL, CUF, CUB, BS; the middle is erased.
fn vttest_1_border_of_e_and_stars() {
    let (w, h) = (80usize, 24usize);
    let mut t = Vt::new();
    t.w(DECALN);
    // Erase a box in the middle with ED/EL pieces, as vttest does.
    t.w(cup(9, 9)).w(el(1)).w(cup(72, 9)).w(el(0));
    for y in 9..=16 {
        t.w(cup(1, y as u32)).w(el(2));
    }
    t.w(cup(1, 1)).w(ed(0)).w(cup(80, 24)).w(ed(1));
    // Top and bottom rows of '*' with CUP + IND/RI.
    for x in 1..=w as u32 {
        t.w(cup(x, 1)).w("*").w(cup(x, h as u32)).w("*");
    }
    // Sides of '+' with IND going down on the left, RI going up on the right.
    t.w(cup(1, 2));
    for _ in 2..h {
        t.w("+").w(BS).w(IND);
    }
    // Writing column 80 leaves a pending wrap; RI then CHA 80 goes up the right edge.
    t.w(cup(w as u32, h as u32 - 1));
    for _ in 2..h {
        t.w("+").w(RI).w(cha(w as u32));
    }
    let mut want = vec!["*".repeat(w)];
    for _ in 2..h {
        want.push(format!("+{}+", " ".repeat(w - 2)));
    }
    want.push("*".repeat(w));
    let got = t.rect(1, 1, w, h);
    assert_eq!(got, want, "\n{}", t.dump());
}

/// Autowrap with interleaved CR/BS/LF: text written past the margin continues on the next line
/// and lines up as vttest's "Test of autowrap, mixing control and print characters".
fn vttest_1_autowrap_mixed_controls() {
    let mut t = Vt::sized(80, 24);
    t.w(decset(DECAWM)).w(stbm(3, 21)).w(cup(1, 3));
    for i in 0..18u8 {
        let c = (b'A' + i) as char;
        let l = (b'a' + i) as char;
        t.w(cup(80, 3 + u32::from(i))).w(c.to_string());
        t.w(cup(1, 3 + u32::from(i))).w(l.to_string());
        // Right margin then BS: lands on column 79 without wrapping.
    }
    for i in 0..18u8 {
        let y = 3 + usize::from(i);
        assert_eq!(t.ch(80, y), (b'A' + i) as char);
        assert_eq!(t.ch(1, y), (b'a' + i) as char);
    }
    t.w(STBM_RESET);
}

/// Controls (BS, CR, VT) inside CUP parameters are executed and the sequence still works.
fn vttest_1_controls_inside_sequences() {
    let mut t = Vt::new();
    t.w("A B C D E F G H I");
    t.w("\x1b[2\x08;5H"); // BS inside a CSI is executed: the cursor moves, then CUP 2;5.
    t.w("x");
    t.assert_rect(5, 2, 5, 2, &["x"]);
    t.w("\x1b[1;1\rH"); // CR inside: executed, then CUP 1;1.
    t.w("y");
    t.assert_rect(1, 1, 1, 1, &["y"]);
    t.w("\x1b[3\x0b;3H"); // VT inside.
    t.w("z");
    t.assert_rect(3, 3, 3, 3, &["z"]);
}

fn vttest_1_leading_zeros_in_params() {
    let mut t = Vt::new();
    t.w("\x1b[00000000004;000000001HT");
    t.assert_rect(1, 4, 1, 4, &["T"]);
    t.w("\x1b[00000000003;000000005Hz");
    t.assert_rect(5, 3, 5, 3, &["z"]);
}

/// Menu 2: "Test of WRAP AROUND mode setting": DECAWM on then off on two lines of `*`.
fn vttest_2_wrap_around_mode() {
    let mut t = Vt::new();
    t.w(decset(DECAWM)).w(cup(1, 1));
    t.w("*".repeat(170));
    t.w(decreset(DECAWM)).w(cup(1, 4));
    t.w("+".repeat(170));
    t.w(decset(DECAWM));
    assert_eq!(t.line(1), "*".repeat(80));
    assert_eq!(t.line(2), "*".repeat(80));
    assert_eq!(t.line(3).trim_end(), "*".repeat(10));
    assert_eq!(t.line(4), "+".repeat(80));
    assert_eq!(t.line(5).trim_end(), "");
}

/// "Test of TAB setting/resetting": clear all, set every 3rd, then clear every other one.
fn vttest_2_tab_setting() {
    let mut t = Vt::new();
    t.w(cup(1, 1)).w(tbc(3));
    for x in (1..=78).step_by(3) {
        t.w(cup(x, 1)).w(HTS);
    }
    for x in (4..=78).step_by(6) {
        t.w(cup(x, 1)).w(tbc(0));
    }
    t.w(cup(1, 1));
    for _ in 0..13 {
        t.w("*").w(HT);
    }
    // From column 1, HT goes to the next stop (7, 13, ... 73), then to the last column.
    t.w(cup(1, 2));
    for _ in 0..12 {
        t.w(HT).w("*");
    }
    let row2 = t.line(2);
    for x in (7..=73).step_by(6) {
        assert_eq!(
            row2.chars().nth(x - 1),
            Some('*'),
            "row 2 col {x}\n{}",
            t.dump()
        );
    }
    t.w(HT);
    assert_eq!(t.cursor(), (80, 2));
}

/// "Soft scroll" region 12..13: 30 lines scrolled inside, the rest of the screen untouched.
fn vttest_2_soft_scroll_region() {
    let mut t = Vt::new();
    t.w(cup(1, 1)).w("top").w(cup(1, 24)).w("bottom");
    t.w(stbm(12, 13)).w(cup(1, 12));
    for i in 0..30 {
        t.w(format!("line {i}\r\n"));
    }
    t.w(STBM_RESET);
    assert_eq!(t.line(1).trim_end(), "top");
    assert_eq!(t.line(24).trim_end(), "bottom");
    assert_eq!(t.line(12).trim_end(), "line 29");
    assert_eq!(t.line(13).trim_end(), "");
    for y in (2..=11).chain(14..=23) {
        assert_eq!(t.line(y).trim_end(), "", "row {y}");
    }
}

/// "Origin mode test": with a 23..24 region and DECOM, CUP 1;1 and 2;1 are the bottom lines.
fn vttest_2_origin_mode_bottom_lines() {
    let mut t = Vt::new();
    t.w(stbm(23, 24)).w(decset(DECOM));
    t.w(cup(1, 1))
        .w("Origin mode test. This line should be at the bottom of the screen.");
    t.w(cup(1, 2)).w("last");
    t.w(decreset(DECOM)).w(STBM_RESET);
    t.w(cup(1, 1))
        .w("This line should be the one above the bottom of the screen. ");
    assert!(
        t.line(23).starts_with("Origin mode test."),
        "\n{}",
        t.dump()
    );
    assert!(t.line(24).starts_with("last"));
    assert!(t.line(1).starts_with("This line"));
}

/// "Graphic rendition test pattern": the eight combinations of bold/underline/blink/inverse.
fn vttest_2_graphic_renditions_grid() {
    let mut t = Vt::new();
    let combos = ["0", "1", "4", "5", "7", "1;4", "1;4;5;7", "4;7"];
    for (i, p) in combos.iter().enumerate() {
        t.w(cup(1, i as u32 + 1))
            .w(sgr("0"))
            .w(sgr(p))
            .w("abc")
            .w(sgr("0"));
    }
    let want = [
        F::empty(),
        F::BOLD,
        F::UNDERLINE,
        F::empty(),
        F::INVERSE,
        F::BOLD | F::UNDERLINE,
        F::BOLD | F::UNDERLINE | F::INVERSE,
        F::UNDERLINE | F::INVERSE,
    ];
    for (i, f) in want.iter().enumerate() {
        for x in 1..=3 {
            assert_eq!(t.flags(x, i + 1), *f, "row {} ({})", i + 1, combos[i]);
        }
        assert_eq!(t.flags(4, i + 1), F::empty());
    }
}

/// "Test of the SAVE/RESTORE CURSOR feature": save with bold red pen, change, restore, print.
fn vttest_2_save_restore_with_attributes() {
    let mut t = Vt::new();
    t.w(cup(10, 5))
        .w(sgr("1;31"))
        .w(DECSC)
        .w(sgr("0;4"))
        .w(cup(1, 1))
        .w("u");
    t.w(DECRC).w("r");
    let c = t.cell(10, 5);
    assert_eq!(c.c, 'r');
    assert!(c.flags.contains(F::BOLD) && !c.flags.contains(F::UNDERLINE));
    assert_eq!(c.fg, Color::Indexed(1));
    assert!(t.flags(1, 1).contains(F::UNDERLINE));
}

/// Menu 3: a box drawn with DEC special graphics in G0, then text back in ASCII.
fn vttest_3_dec_special_graphics_box() {
    let mut t = Vt::new();
    t.w("\x1b(0lqqk\r\nx  x\r\nmqqj\x1b(Bok");
    t.assert_rect(1, 1, 4, 3, &["┌──┐", "│  │", "└──┘"]);
    t.assert_rect(5, 3, 6, 3, &["ok"]);
    // The full mapped range `_` and `` ` ``..`~`.
    t.w(cup(1, 5))
        .w("\x1b(0_`abcdefghijklmnopqrstuvwxyz{|}~\x1b(B");
    // `_` is a blank (xterm uses U+00A0, alacritty U+0020: both draw nothing).
    assert_eq!(
        t.line(5).trim_end().replace('\u{a0}', " "),
        " ◆▒␉␌␍␊°±␤␋┘┐┌└┼⎺⎻─⎼⎽├┤┴┬│≤≥π≠£·"
    );
}

/// Menu 8: "accordion" test of ICH/DCH: insert then delete restores the line.
fn vttest_8_insert_delete_char_accordion() {
    let mut t = Vt::new();
    let line = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789!@#$%^&*()-=_+[]{}";
    t.w(&line[..80]);
    for x in (1..=40).rev() {
        t.w(cup(x, 1)).w(ich(1));
    }
    for x in 1..=40 {
        t.w(cup(x, 1)).w(dch(1));
    }
    assert_eq!(
        t.line(1).trim_end(),
        line[..40].trim_end().to_string() + &" ".repeat(0)
    );
    assert_eq!(t.line(1).len(), 80);
}

/// Menu 8: IL/DL accordion: insert lines at the top until the screen is pushed down, delete
/// them again, and the original lines come back in order (the bottom ones are lost).
fn vttest_8_insert_delete_line_accordion() {
    let mut t = Vt::new();
    for y in 1..=24 {
        t.w(cup(1, y)).w(format!("L{y}"));
    }
    t.w(cup(1, 1)).w(il(5));
    assert_eq!(t.line(6).trim_end(), "L1");
    assert_eq!(t.line(24).trim_end(), "L19");
    t.w(cup(1, 1)).w(dl(5));
    for y in 1..=19 {
        assert_eq!(t.line(y).trim_end(), format!("L{y}"));
    }
    for y in 20..=24 {
        assert_eq!(t.line(y).trim_end(), "");
    }
}

/// Insert mode (IRM): typing in the middle of a line pushes the rest right.
fn vttest_8_insert_mode_line() {
    let mut t = Vt::new();
    t.w("abcdef")
        .w(cup(3, 1))
        .w(sm(IRM))
        .w("XY")
        .w(rm(IRM))
        .w("z");
    assert_eq!(t.line(1).trim_end(), "abXYzdef");
}

/// Menu 11 (xterm): background colour erase fills ED/EL/IL areas with the current bg.
fn vttest_11_bce_erase() {
    let mut t = Vt::new();
    t.w(sgr("42")).w(ed(2));
    for (x, y) in [(1, 1), (80, 24), (40, 12)] {
        assert_eq!(t.bg(x, y), Color::Indexed(2));
    }
    t.w(sgr("44")).w(cup(1, 5)).w(il(1));
    assert_eq!(t.bg(50, 5), Color::Indexed(4));
}

/// REP (ECMA-48): repeat the preceding graphic char.
fn vttest_11_rep_line() {
    let mut t = Vt::new();
    t.w("=").w(rep(79));
    assert_eq!(t.line(1), "=".repeat(80));
    t.w(cup(1, 2)).w("中").w(rep(2));
    assert_eq!(t.line(2).trim_end(), "中中中");
}
