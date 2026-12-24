//! Protection, selective erase, rectangles.

use crate::Terminal;

fn term(input: &str) -> Terminal {
    let mut t = Terminal::new(8, 4, 100);
    t.feed(input.as_bytes());
    t
}

fn screen(t: &Terminal) -> String {
    (0..t.rows() as usize)
        .map(|r| t.row_text(r).trim_end().to_owned())
        .collect::<Vec<_>>()
        .join("|")
}

fn after(input: &str) -> String {
    screen(&term(input))
}

const FULL: &str = "01234567\r\nabcdefgh\r\nABCDEFGH\r\nijklmnop";

fn full(input: &str) -> String {
    after(&format!("{FULL}{input}"))
}

#[test]
fn dec_protection() {
    let row = "ab\x1b[1\"qcd\x1b[0\"qef\x1b[1;4H";
    let sel = |s: &str| after(&format!("{row}{s}"));
    assert_eq!(sel("\x1b[?K"), "abcd|||");
    assert_eq!(sel("\x1b[?1K"), "  cdef|||");
    assert_eq!(sel("\x1b[?2K"), "  cd|||");
    assert_eq!(sel("\x1b[?J"), "abcd|||");
    assert_eq!(sel("\x1b[?1J"), "  cdef|||");
    assert_eq!(sel("\x1b[?2J"), "  cd|||");
    assert_eq!(sel("\x1b[1;2;1;5${"), "a cd f|||");
    // The other ways to erase do not look at it.
    assert_eq!(sel("\x1b[2K"), "|||");
    assert_eq!(sel("\x1b[2J"), "|||");
    assert_eq!(sel("\x1b[99X"), "abc|||");
    assert_eq!(sel("\x1b[1;1;4;8$z"), "|||");
    // SGR 0 leaves it on, 2 turns it off, other values are ignored.
    assert_eq!(
        after("\x1b[1\"q\x1b[1;31ma\x1b[mb\x1b[7\"qc\x1b[2\"qd\x1b[?2K"),
        "abc|||"
    );
    // DECRC brings it back, DECSTR ends it.
    assert_eq!(
        after("\x1b[1\"q\x1b7\x1b[\"qa\x1b8\x1b[Cb\x1b[?2K"),
        " b|||"
    );
    assert_eq!(after("\x1b[1\"qa\x1b[!pb\x1b[?2K"), "a|||");
    // Both halves of a wide char stay or go.
    assert_eq!(after("\x1b[1\"q한\x1b[\"q글x\x1b[1;2H\x1b[?1K"), "한글x|||");
    assert_eq!(after("\x1b[1\"q한\x1b[\"q글x\x1b[1;3H\x1b[?1K"), "한  x|||");
}

#[test]
fn iso_protection() {
    let row = "ab\x1bVcd\x1bWef\x1b[1;4H";
    let ed = |s: &str| after(&format!("{row}{s}"));
    assert_eq!(ed("\x1b[K"), "abcd|||");
    assert_eq!(ed("\x1b[1K"), "  cdef|||");
    assert_eq!(ed("\x1b[J"), "abcd|||");
    assert_eq!(ed("\x1b[1J"), "  cdef|||");
    assert_eq!(ed("\x1b[2J"), "  cd|||");
    assert_eq!(ed("\x1b[1;1H\x1b[5X"), "  cd f|||");
    // DECSCA switches back to the DEC way.
    assert_eq!(ed("\x1b[\"q\x1b[2K"), "|||");
    // ED 2 without protected cells still goes to the scrollback.
    let t = term("one\r\ntwo\x1bV\x1bW\x1b[2J");
    assert_eq!(t.history_size(), 2);
    assert_eq!(term(&format!("{row}\x1b[2J")).history_size(), 0);
}

#[test]
fn rectangles() {
    assert_eq!(
        full("\x1b[2;3;3;5$z"),
        "01234567|ab   fgh|AB   FGH|ijklmnop"
    );
    assert_eq!(
        full("\x1b[88;2;3;3;5$x"),
        "01234567|abXXXfgh|ABXXXFGH|ijklmnop"
    );
    assert_eq!(
        full("\x1b[163;4;8$x"),
        "01234567|abcdefgh|ABCDEFGH|ijklmno£"
    );
    // Defaults: the whole screen.
    assert_eq!(full("\x1b[$z"), "|||");
    assert_eq!(full("\x1b[46;3$x"), "01234567|abcdefgh|........|........");
    // Clipped, or nothing at all.
    assert_eq!(
        full("\x1b[46;4;7;99;99$x"),
        "01234567|abcdefgh|ABCDEFGH|ijklmn.."
    );
    let same = full("");
    for s in [
        "\x1b[46;3;1;2;8$x",
        "\x1b[46;1;5;4;4$x",
        "\x1b[46;5;1;9;9$x",
        "\x1b[31$x",
        "\x1b[127$x",
        "\x1b[159$x",
        "\x1b[256$x",
        "\x1b[$x",
        "\x1b[3;1;2;8$z",
        "\x1b[3;1;2;8;1;1;1;1$v",
        "\x1b[1;1;2;2;1;5;1$v",
    ] {
        assert_eq!(full(s), same, "{s:?}");
    }
    // The cursor stays, the pen is used, a fill goes through the charset.
    let mut t = term("\x1b[2;2H\x1b[1;32m\x1b(0\x1b[113;1;1;1;2$x");
    assert_eq!(screen(&t), "──|||");
    assert_eq!(
        t.cursor().row.map(|r| (r as i32, t.cursor().col as i32)),
        Some((1, 1))
    );
    let cells: Vec<_> = t.row(0).collect();
    assert!(cells[0].flags.contains(crate::CellFlags::BOLD));
    assert_eq!(cells[0].fg, crate::Color::Indexed(2));
    // DECOM: from the margins, and inside them.
    t.feed(b"\x1b(B\x1b[m\x1b[2J\x1b[2;3r\x1b[?69h\x1b[3;5s\x1b[?6h\x1b[35;1;2;9;9$x");
    assert_eq!(screen(&t), "|   ##|   ##|");
    // Without DECOM the margins mean nothing.
    t.feed(b"\x1b[?6l\x1b[43;4;1;4;8$x");
    assert_eq!(screen(&t), "|   ##|   ##|++++++++");
}

#[test]
fn copies() {
    let copy = |s: &str| full(&format!("\x1b[{s}$v"));
    assert_eq!(
        copy("1;1;2;2;1;3;4;1"),
        "01234567|abcdefgh|ABC01FGH|ijkabnop"
    );
    // Overlapping, both ways.
    assert_eq!(
        copy("1;1;3;7;1;2;2;1"),
        "01234567|a0123456|Aabcdefg|iABCDEFG"
    );
    assert_eq!(
        copy("2;2;4;8;1;1;1;1"),
        "bcdefgh7|BCDEFGHh|jklmnopH|ijklmnop"
    );
    // Cut off at the edge.
    assert_eq!(
        copy("1;1;4;8;1;4;7;1"),
        "01234567|abcdefgh|ABCDEFGH|ijklmn01"
    );
    // Attributes come along; a glyph cut in half does not.
    let t = term("\x1b[31ma한b\x1b[m\x1b[1;1;1;2;1;3;1$v\x1b[1;1;1;4;1;4;5$v");
    assert_eq!(screen(&t), "a한b||a|    a한b");
    let red = t.row(3).nth(4).map(|c| c.fg);
    assert_eq!(red, Some(crate::Color::Indexed(1)));
    // Protection is copied too, and a copy lands on protected cells.
    assert_eq!(
        after("\x1b[1\"qab\x1b[\"q\r\ncd\x1b[1;1;1;1;1;2;2$v\x1b[?2J"),
        "ab| a||"
    );
}

/// The bit has to survive the compressed scrollback and a new width.
#[test]
fn protection_in_the_scrollback() {
    let mut t = Terminal::new(8, 2, 5000);
    t.feed(b"\x1b[1\"qkeep\x1b[\"qgone\r\n");
    for _ in 0..3000 {
        t.feed(b"line\r\n");
    }
    t.compact();
    let mut copy = Terminal::new(8, 2, 5000);
    copy.feed_snapshot(&t.snapshot());
    assert_eq!(t.difference(&mut copy, false), None);
    let top = t.first_stored_line();
    let bits = |t: &Terminal, abs| {
        let row = t.line_cells(abs).expect("a stored line");
        row.iter()
            .map(|c| c.flags.contains(super::PROTECTED))
            .collect::<Vec<_>>()
    };
    let want = [true, true, true, true, false, false, false, false];
    assert_eq!(bits(&t, top), want);
    t.resize(6, 2);
    assert_eq!(bits(&t, t.first_stored_line()), want[..6]);
}

/// Where a selective erase starts or ends inside a protected wide char, the char stays whole.
#[test]
fn a_protected_wide_char_is_not_cut() {
    for erase in ["\x1b[1;4H\x1b[?K", "\x1b[1;3H\x1b[?1K", "\x1b[1;4;1;8${"] {
        let mut t = Terminal::new(8, 2, 0);
        t.feed(format!("ab\x1b[1\"q가\x1b[0\"qcd{erase}").as_bytes());
        assert!(t.text(false, None).contains('가'), "{erase:?}");
    }
}

/// A char that joins a cluster and makes it wide: the second half is protected like the first.
#[test]
fn a_protected_cluster_stays_whole() {
    // A flag, and a heart that its VS16 widens; in place, and carried to the next line from the
    // last column and from the right margin.
    for cluster in ["\u{1f1f0}\u{1f1f7}", "\u{2764}\u{fe0f}"] {
        for (before, want) in [
            ("", format!("{cluster}|||")),
            ("\x1b[1;8H", format!("|{cluster}||")),
            ("\x1b[?69h\x1b[1;4s\x1b[1;4H", format!("|{cluster}||")),
        ] {
            assert_eq!(
                after(&format!("{before}\x1b[1\"q{cluster}\x1b[\"q\x1b[?2J")),
                want,
                "{before:?}"
            );
        }
    }
    // Half of a protected wide char, copied, is a protected blank.
    let mut t = term("\x1b[1\"q\x1b[44m\u{d55c}\x1b[\"q\x1b[m\x1b[1;1;1;1;1;3;1;1$v\x1b[?2J");
    assert_eq!(
        t.row(2).next().map(|c| c.bg),
        Some(crate::Color::Indexed(4))
    );
    t.feed(b"\x1b[2J");
    assert_eq!(t.row(2).next().map(|c| c.bg), Some(crate::Color::Bg));
}
