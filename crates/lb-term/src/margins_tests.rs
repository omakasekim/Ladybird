//! Left and right margins, reverse wraparound, column functions.

use crate::Terminal;
use crate::alacritty_terminal::term::cell::Flags;

fn term(input: &str) -> Terminal {
    let mut t = Terminal::new(10, 5, 100);
    t.feed(input.as_bytes());
    t
}

/// Rows without trailing blanks, joined with `|`.
fn screen(t: &Terminal) -> String {
    (0..t.rows() as usize)
        .map(|r| t.row_text(r).trim_end().to_owned())
        .collect::<Vec<_>>()
        .join("|")
}

/// Column, row (1-based), wrap pending.
fn cursor(t: &Terminal) -> (usize, i32, bool) {
    let c = &t.term().grid().cursor;
    (c.point.column.0 + 1, c.point.line.0 + 1, c.input_needs_wrap)
}

/// Five rows of digits, margins at columns 3 and 6.
const FULL: &str =
    "0123456789\r\nabcdefghij\r\nABCDEFGHIJ\r\nklmnopqrst\r\nKLMNOPQRST\x1b[?69h\x1b[3;6s";

fn full(input: &str) -> Terminal {
    term(&format!("{FULL}{input}"))
}

#[test]
fn setting_the_margins() {
    // Off: SCOSC, whatever the parameters.
    let mut t = term("\x1b[2;4H\x1b[3;6s\x1b[H\x1b[u");
    assert_eq!(cursor(&t), (4, 2, false));
    t.feed(b"\x1b[?69h");
    assert_eq!(cursor(&t), (1, 1, false));
    t.feed(b"\x1b[2;4H\x1b[3;6s");
    assert_eq!(cursor(&t), (1, 1, false));
    assert_eq!(t.mode_state.xt.lr, Some((2, 5)));
    // The left one must be left of the right one.
    t.feed(b"\x1b[2;4H\x1b[6;6s\x1b[7;3s");
    assert_eq!(
        (t.mode_state.xt.lr, cursor(&t)),
        (Some((2, 5)), (4, 2, false))
    );
    t.feed(b"\x1b[4;200s");
    assert_eq!(t.mode_state.xt.lr, Some((3, 9)));
    t.feed(b"\x1b[s");
    assert_eq!(t.mode_state.xt.lr, None);
    for end in ["\x1b[?69l", "\x1bc", "\x1b[!p", "\x1b#8"] {
        let t = full(end);
        assert_eq!(t.mode_state.xt.lr, None, "{end:?}");
        assert_eq!(t.mode_state.xt.lrmm, end == "\x1b#8", "{end:?}");
    }
    let mut t = full("");
    t.resize(12, 5);
    assert_eq!((t.mode_state.xt.lr, t.mode_state.xt.lrmm), (None, true));
}

#[test]
fn printing_wraps_between_the_margins() {
    let t = term("\x1b[?69h\x1b[3;6s\x1b[1;3Habcdefghij");
    assert_eq!(screen(&t), "  abcd|  efgh|  ij||");
    // No row continues the one above it for a reflow or a copy.
    for r in 0..5 {
        assert!(
            t.row_cells(r)
                .iter()
                .all(|c| !c.flags.contains(Flags::WRAPLINE))
        );
    }
    // From left of the margins up to the right one, from right of them to the edge.
    assert_eq!(
        screen(&term("\x1b[?69h\x1b[3;6s12345678")),
        "123456|  78|||"
    );
    assert_eq!(
        screen(&term("\x1b[?69h\x1b[3;6s\x1b[1;7Habcdef")),
        "      abcd|  ef|||"
    );
    let t = term("\x1b[?69h\x1b[3;6s\x1b[1;3Habcd");
    assert_eq!(cursor(&t), (6, 1, true));
    // Without autowrap the last column is overwritten.
    assert_eq!(
        screen(&term("\x1b[?69h\x1b[3;6s\x1b[?7l\x1b[1;3Habcdefg")),
        "  abcg||||"
    );
    // Wide chars and clusters that do not fit.
    let t = term("\x1b[?69h\x1b[3;6s\x1b[1;3Habc한x");
    assert_eq!(screen(&t), "  abc|  한x|||");
    let t = term("\x1b[?69h\x1b[3;6s\x1b[1;3Habc❤\u{FE0F}x");
    assert_eq!(screen(&t), "  abc|  ❤\u{FE0F}x|||");
    assert_eq!(cursor(&t), (6, 2, false));
    // A cluster is not joined across the left margin.
    let t = term("\x1b[?69h\x1b[3;6s\x1b[1;2H\u{1F1F0}\u{1F1F7}");
    assert_eq!(t.row_cells(0)[1].c, '\u{1F1F0}');
    assert_eq!(t.row_cells(0)[2].c, '\u{1F1F7}');
}

#[test]
fn a_wrap_at_the_bottom_scrolls_the_rectangle() {
    let t = full("\x1b[5;5HUVWXY");
    assert_eq!(
        screen(&t),
        "01cdef6789|abCDEFghij|ABmnopGHIJ|klMNUVqrst|KLWXY QRST"
    );
    assert_eq!(t.history_size(), 0);
    assert_eq!(t.extra.evicted, 0);
}

#[test]
fn scrolling_moves_only_the_rectangle() {
    let up = "01cdef6789|abCDEFghij|ABmnopGHIJ|klMNOPqrst|KL    QRST";
    let down = "01    6789|ab2345ghij|ABcdefGHIJ|klCDEFqrst|KLmnopQRST";
    assert_eq!(screen(&full("\x1b[5;3H\n")), up);
    assert_eq!(screen(&full("\x1b[5;3H\x1bD")), up);
    assert_eq!(screen(&full("\x1b[S")), up);
    assert_eq!(screen(&full("\x1b[1;3H\x1bM")), down);
    assert_eq!(screen(&full("\x1b[T")), down);
    // Outside the margins the cursor waits on the last row.
    let same = screen(&full(""));
    for c in [1, 2, 7, 10] {
        let t = full(&format!("\x1b[5;{c}H\n\x1bD"));
        assert_eq!((screen(&t), cursor(&t)), (same.clone(), (c, 5, false)));
        let t = full(&format!("\x1b[1;{c}H\x1bM"));
        assert_eq!((screen(&t), cursor(&t)), (same.clone(), (c, 1, false)));
    }
    // With a scroll region, and further than it is high.
    assert_eq!(
        screen(&full("\x1b[2;4r\x1b[2S")),
        "0123456789|abmnopghij|AB    GHIJ|kl    qrst|KLMNOPQRST"
    );
    assert_eq!(
        screen(&full("\x1b[2;4r\x1b[99T")),
        "0123456789|ab    ghij|AB    GHIJ|kl    qrst|KLMNOPQRST"
    );
    // The scrollback only takes whole rows.
    assert_eq!(full("\x1b[9S\x1b[5;3H\n\n\n").history_size(), 0);
}

#[test]
fn lines_and_chars() {
    let t = full("\x1b[2;4H\x1b[2L");
    assert_eq!(
        screen(&t),
        "0123456789|ab    ghij|AB    GHIJ|klcdefqrst|KLCDEFQRST"
    );
    assert_eq!(cursor(&t), (3, 2, false));
    assert_eq!(
        screen(&full("\x1b[2;4H\x1b[M")),
        "0123456789|abCDEFghij|ABmnopGHIJ|klMNOPqrst|KL    QRST"
    );
    let row = |s: &str| full(s).row_text(1).trim_end().to_owned();
    assert_eq!(row("\x1b[2;4H\x1b[@"), "abc deghij");
    assert_eq!(row("\x1b[2;4H\x1b[99@"), "abc   ghij");
    assert_eq!(row("\x1b[2;4H\x1b[P"), "abcef ghij");
    assert_eq!(row("\x1b[2;4H\x1b[99P"), "abc   ghij");
    assert_eq!(row("\x1b[2;4H\x1b[4hXY"), "abcXYdghij");
    for outside in [2, 7] {
        for f in ["@", "P", "L", "M"] {
            assert_eq!(
                row(&format!("\x1b[2;{outside}H\x1b[{f}")),
                "abcdefghij",
                "{f}"
            );
        }
    }
    // Erasing does not look at them.
    assert_eq!(row("\x1b[2;4H\x1b[K"), "abc");
    assert_eq!(row("\x1b[2;4H\x1b[5X"), "abc     ij");
    // A wide char on a margin is cut.
    let t = term("ab한cd글\x1b[?69h\x1b[4;7s\x1b[1;4H\x1b[P");
    assert_eq!(t.row_text(0).trim_end(), "ab cd");
}

#[test]
fn moving_the_cursor() {
    let at = |s: &str| {
        let c = cursor(&full(s));
        (c.0, c.1)
    };
    assert_eq!(at("\x1b[2;4H\x1b[99C"), (6, 2));
    assert_eq!(at("\x1b[2;7H\x1b[99C"), (10, 2));
    assert_eq!(at("\x1b[2;4H\x1b[99D"), (3, 2));
    assert_eq!(at("\x1b[2;2H\x1b[99D"), (1, 2));
    assert_eq!(at("\x1b[2;3H\x08"), (3, 2));
    assert_eq!(at("\x1b[2;5H\r"), (3, 2));
    assert_eq!(at("\x1b[2;2H\r"), (1, 2));
    assert_eq!(at("\x1b[2;5H\x1b[E"), (3, 3));
    assert_eq!(at("\x1b[2;2H\x1b[F"), (1, 1));
    assert_eq!(at("\x1b[2;5H\x1bE"), (3, 3));
    assert_eq!(at("\x1b[2;3H\t"), (6, 2));
    assert_eq!(at("\x1b[2;7H\t"), (9, 2));
    assert_eq!(at("\x1b[2;9H\x1b[Z"), (1, 2));
    // HPR and CUP are not held back outside DECOM.
    assert_eq!(at("\x1b[2;4H\x1b[5a"), (9, 2));
    assert_eq!(at("\x1b[2;9H"), (9, 2));
    // In DECOM columns count from the left margin.
    let mut t = full("\x1b[2;4r\x1b[?6h");
    assert_eq!(cursor(&t), (3, 2, false));
    t.feed(b"\x1b[2;2H");
    assert_eq!(cursor(&t), (4, 3, false));
    t.feed(b"\x1b[99;99H");
    assert_eq!(cursor(&t), (6, 4, false));
    t.feed(b"\x1b[2G");
    assert_eq!(cursor(&t), (4, 4, false));
    t.feed(b"\x1b[99a");
    assert_eq!(cursor(&t), (6, 4, false));
    let replies: Vec<_> = t.feed(b"\x1b[6n\x1b[?6n");
    let text = format!("{replies:?}");
    let want = |s: &str| format!("{:?}", s.as_bytes());
    assert!(text.contains(want("\x1b[3;4R").as_str()), "{text}");
    assert!(text.contains(want("\x1b[?3;4;1R").as_str()), "{text}");
    t.feed(b"\x1b[r");
    assert_eq!(cursor(&t), (3, 1, false));
}

#[test]
fn columns() {
    let t = full("\x1b[2;4r\x1b[3;4H\x1b['}");
    assert_eq!(
        screen(&t),
        "0123456789|abc deghij|ABC DEGHIJ|klm noqrst|KLMNOPQRST"
    );
    assert_eq!(cursor(&t), (4, 3, false));
    assert_eq!(
        screen(&full("\x1b[2;4r\x1b[3;4H\x1b[2'~")),
        "0123456789|abcf  ghij|ABCF  GHIJ|klmp  qrst|KLMNOPQRST"
    );
    // DECBI and DECFI scroll at the margins only.
    assert_eq!(
        screen(&full("\x1b[2;4r\x1b[3;3H\x1b6")),
        "0123456789|ab cdeghij|AB CDEGHIJ|kl mnoqrst|KLMNOPQRST"
    );
    assert_eq!(
        screen(&full("\x1b[2;4r\x1b[3;6H\x1b9")),
        "0123456789|abdef ghij|ABDEF GHIJ|klnop qrst|KLMNOPQRST"
    );
    let same = screen(&full(""));
    for (from, f, to) in [
        ("\x1b[3;4H", "\x1b6", 3),
        ("\x1b[3;4H", "\x1b9", 5),
        ("\x1b[3;1H", "\x1b6", 1),
        ("\x1b[3;10H", "\x1b9", 10),
        // Between the side margins, but above the region.
        ("\x1b[1;3H", "\x1b6", 3),
        ("\x1b[1;6H", "\x1b9", 6),
        ("\x1b[1;4H", "\x1b['}", 4),
        ("\x1b[3;2H", "\x1b['~", 2),
    ] {
        let t = full(&format!("\x1b[2;4r{from}{f}"));
        assert_eq!(
            (screen(&t), cursor(&t).0),
            (same.clone(), to),
            "{from:?} {f:?}"
        );
    }
    // Without margins the whole width moves.
    assert_eq!(term("abc\x1b[1;1H\x1b6").row_text(0).trim_end(), " abc");
}

#[test]
fn reverse_wraparound() {
    let at = |s: &str| {
        let c = cursor(&term(s));
        (c.0, c.1)
    };
    // Mode 45: only back over a line that wrapped.
    assert_eq!(at("\x1b[?45h0123456789a\x08\x08"), (10, 1));
    assert_eq!(at("\x1b[?45h0123456789a\x1b[4D"), (8, 1));
    assert_eq!(at("\x1b[?45hx\r\n\x08"), (1, 2));
    assert_eq!(at("\x1b[?45h\x08"), (1, 1));
    // Not without autowrap.
    assert_eq!(at("0123456789a\x1b[?45h\x1b[?7l\x08\x08"), (1, 2));
    // A pending wrap counts as one column.
    assert_eq!(at("\x1b[?45h0123456789\x08"), (10, 1));
    // Mode 1045: always, and from the top margin to the bottom one.
    assert_eq!(at("\x1b[?1045hx\r\n\x08"), (10, 1));
    assert_eq!(at("\x1b[?1045h\x08"), (10, 5));
    assert_eq!(at("\x1b[?1045h\x1b[2;4r\x1b[2;1H\x08"), (10, 4));
    assert_eq!(at("\x1b[?1045h\x1b[2;4r\x1b[H\x08"), (1, 1));
    // Between margins.
    let m = "\x1b[?69h\x1b[3;6s";
    assert_eq!(at(&format!("{m}\x1b[?1045h\x1b[3;3H\x08")), (6, 2));
    assert_eq!(at(&format!("{m}\x1b[?1045h\x1b[3;1H\x08")), (6, 2));
    assert_eq!(at(&format!("{m}\x1b[?45h\x1b[1;3Habcde\x08\x08")), (6, 1));
    assert_eq!(at(&format!("{m}\x1b[?45h\x1b[2;3H\x08")), (3, 2));
    // The mark moves with the row, and an erased row has none.
    let two = format!("{m}\x1b[?45h\x1b[4;3Habcde\n\n\r");
    assert_eq!(at(&format!("{two}\x1b[3;3H\x08")), (6, 2));
    assert_eq!(at(&format!("{two}\x1b[2;1H\x1b[K\x1b[3;3H\x08")), (3, 3));
    // Endless counts end.
    assert_eq!(at("\x1b[?1045h\x1b[65535D"), (6, 2));
}

/// A wrap pending at a margin that is gone when DECRC brings it back would print, and wrap, in
/// the middle of a row.
#[test]
fn a_pending_wrap_needs_its_margin() {
    let t = term("\x1b[?69h\x1b[3;6s\x1b[1;3Habcd\x1b7\x1b[?69l\x1b8X");
    assert_eq!(screen(&t), "  abcX||||");
    assert_eq!(cursor(&t), (7, 1, false));
}

#[test]
fn everything_a_margin_moves_is_damaged() {
    for f in [
        "\x1b[S",
        "\x1b[T",
        "\x1b[L",
        "\x1b[M",
        "\x1b['}",
        "\x1b['~",
        "\x1b[1;1;2;2;1;4;4$v",
        "\x1b[88;1;1;5;5$x",
        "\x1b[1;1;5;5$z",
        "\x1b[?2J",
    ] {
        let mut t = full("\x1b[2;4H");
        let _ = t.damage();
        t.reset_damage();
        t.feed(f.as_bytes());
        assert!(matches!(t.damage(), crate::Damage::Full), "{f:?}");
    }
    // Text on a row the cursor came to and left without a jump.
    let mut t = full("\x1b[1;3H");
    let _ = t.damage();
    t.reset_damage();
    t.feed(b"\nx\ny\r\x1b[?25l\x1b[A\x1b[A");
    let crate::Damage::Partial(rows) = t.damage() else {
        panic!("full damage");
    };
    let rows: Vec<_> = rows.map(|d| d.0).collect();
    assert!(rows.contains(&1) && rows.contains(&2), "{rows:?}");
}
