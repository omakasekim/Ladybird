//! A snapshot read as one gives exactly the terminal it was taken of.

use super::*;

fn escape(b: &[u8]) -> String {
    b.escape_ascii().to_string()
}

/// `a` after `input`, and a new terminal fed its snapshot, which must be the same.
#[track_caller]
fn copy(cols: u16, rows: u16, scrollback: usize, input: &[u8]) -> (Terminal, Terminal) {
    let mut a = Terminal::new(cols, rows, scrollback);
    a.feed(input);
    let snapshot = a.snapshot();
    let mut b = Terminal::new(cols, rows, scrollback);
    b.feed_snapshot(&snapshot);
    if let Some(d) = a.difference(&mut b, false) {
        panic!(
            "{d}\ninput {}\nsnapshot {}",
            escape(input),
            escape(&snapshot)
        );
    }
    assert_eq!(
        escape(&b.snapshot()),
        escape(&snapshot),
        "{}",
        escape(input)
    );
    (a, b)
}

/// Same, and both go on the same way.
#[track_caller]
fn copy_then(cols: u16, rows: u16, input: &[u8], then: &[u8]) -> (Terminal, Terminal) {
    let (mut a, mut b) = copy(cols, rows, 50, input);
    a.feed(then);
    b.feed(then);
    if let Some(d) = a.difference(&mut b, false) {
        panic!("{d}\ninput {} then {}", escape(input), escape(then));
    }
    (a, b)
}

/// A new terminal fed a snapshot of the newest `lines` lines of `a`, which loses the others: the
/// two must be the same.
#[track_caller]
fn newest(a: &mut Terminal, lines: usize) -> Terminal {
    let older = (a.top_abs() - a.first_stored_line()) as usize > lines;
    let snapshot = a.snapshot_last(lines);
    let mut b = Terminal::new(a.cols(), a.rows(), a.scrollback);
    b.feed_snapshot(&snapshot);
    a.set_scrollback(lines);
    if let Some(d) = a.difference(&mut b, false) {
        panic!("{d}\n{lines} lines, snapshot {}", escape(&snapshot));
    }
    let end = snapshot.windows(HIDDEN.len()).position(|w| w == HIDDEN);
    let letters = end.map_or(&[][..], |at| &snapshot[at + HIDDEN.len()..]);
    let letters = letters.split(|b| *b == 0x1b).next().unwrap_or(&[]);
    let said = letters.contains(&(OLDER as u8));
    assert_eq!(said, older, "{lines} lines, letters {}", escape(letters));
    b
}

#[test]
fn plain_output_needs_no_exact_part() {
    for input in [
        &b"$ ls\r\nfile\tother\r\n$ \x1b[?2004h"[..],
        "한국어 e\u{301} \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} ❤\u{FE0F} 🇰🇷\r\n".as_bytes(),
        "xxxxxxxxx한 wraps with a gap\r\n".as_bytes(),
        b"0123456789wrapped\x1b[1;31mred\x1b[0m\r\n\x1b[?1049h\x1b[2;2Hfull\x1b[H",
    ] {
        let mut t = Terminal::new(10, 6, 50);
        t.feed(input);
        let s = t.snapshot();
        assert!(!s.starts_with(HEAD), "{}", escape(&s));
        copy(10, 6, 50, input);
    }
}

/// Parked by an earlier round as impossible to replay (fuzz/known/snapshot).
#[test]
fn states_no_output_can_rebuild() {
    // A soft wrap on the last row of the screen.
    let (a, b) = copy(4, 2, 0, b"abcdefgh\x1b[1;1H\x1b[1;1r\x1b[2;4HZZ");
    assert_eq!(a.text(true, None), b.text(true, None));
    // A wide char's leading spacer whose wide char was erased, or that kept other colours.
    copy(3, 3, 5, "ab한\x1b[2;1H\x1b[K".as_bytes());
    copy(3, 3, 5, "ab\x1b[31m한\x1b[2;1H\x1b[32m글".as_bytes());
    // Tab marks at the end of wrapped rows, on one row too.
    copy(2, 1, 3, b"a\t\x1b[1Gbcde");
    copy(2, 2, 0, b"1u2\t\x1b[AZ\n3");
    // Clusters written without autowrap, regional indicators that never paired.
    copy(
        4,
        2,
        5,
        "\x1b[?7labcd\u{1F1F0}\u{1F1F7}\x1b[?7hxy".as_bytes(),
    );
    copy(
        10,
        3,
        0,
        "\x1b[?7labcdefgh\u{1F1F0}x\u{1F1F0}\x1b[?7hZ".as_bytes(),
    );
    // A pending wrap on a row that wraps already.
    copy_then(2, 9, b"qtle\x1bM", b"Z");
}

#[test]
fn both_screens_and_what_they_saved() {
    // DECSC on the alternate screen outlives it.
    copy_then(
        10,
        4,
        b"\x1b[?1049h\x1b[3;4H\x1b[31m\x0e\x1b7\x1b[?1049lback",
        b"\x1b[?1049h\x1b8X",
    );
    // Mode 47 keeps the cursor DECSC saved on the primary screen.
    copy_then(
        10,
        4,
        b"one\x1b7\r\ntwo\x1b[?47h\x1b[4;4Halt",
        b"\x1b[?47l+\x1b8*",
    );
    copy_then(10, 4, b"one\r\ntwo\x1b[?1049halt", b"\x1b[?1049l!");
    // Origin mode and a shifted charset saved by DECSC.
    copy_then(
        10,
        6,
        b"\x1b[2;4r\x1b[?6h\x1b)0\x0e\x1b7\x1b[?6l\x0f",
        b"\x1b8q\x1b[?1049h\x1b[?1049lq",
    );
    copy_then(
        10,
        6,
        b"\x1b7\x1b[?6h\x1b7\x1b[?1049h",
        b"\x1b[?1049l\x1b8\x1b[6n",
    );
}

#[test]
fn modes_stacks_and_shifts() {
    // Kitty keyboard stacks of both screens, title stack, G2/G3 in GL, single shift, UTF-8 mouse.
    let stacks = b"\x1b[>1u\x1b[>5u\x1b[?1049h\x1b[>3u\x1b[>0u";
    copy_then(10, 3, stacks, b"\x1b[<1u\x1b[?1049l\x1b[<1u");
    copy_then(
        10,
        3,
        &[stacks, &b"\x1b[?1049l"[..]].concat(),
        b"\x1b[?1049h\x1b[<1u",
    );
    let (a, _) = copy_then(
        10,
        3,
        b"\x1b]2;one\x07\x1b[22t\x1b]2;two\x07\x1b[22;0t\x1b]2;three\x07",
        b"\x1b[23t\x1b[23t",
    );
    assert_eq!(a.title(), "one");
    copy_then(
        10,
        3,
        b"\x1b[22t\x1b]2;x\x07\x1b[22t\x1b[23t\x1b[23t\x1b[22t",
        b"\x1b[23t",
    );
    copy_then(10, 3, b"\x1b*0\x1bnq", b"q\x0fq");
    copy_then(10, 3, b"\x1b+0\x1boq", b"q");
    copy_then(10, 3, b"\x1b*0\x1bN", b"qq");
    copy_then(10, 3, b"\x1b+0\x1bO", b"qq");
    copy_then(10, 3, b"\x1b[?1005h\x1b[?1000h", b"");
    // REP right after the character it repeats.
    let (a, _) = copy_then(20, 3, b"ab-", b"\x1b[5b");
    assert_eq!(a.row_text(0), "ab------");
}

#[test]
fn a_snapshot_at_any_byte_continues_the_same() {
    // 2x2 RGB pixels in two chunks, a sixel, an iTerm2 multipart image.
    let session: &[u8] = "x\x1b[1;38:2::10:20:30;4:3mstyled\x1b[0m\r\n\
        \x1b]8;id=a;https://example.com/a;b\x1b\\link\x1b]8;;\x1b\\ \
        \x1b[?2026hheld\x1b[31m back\x1b[?2026l\x1b[0m한글\x1b[3;1H\x1b(0qq\x1b(B\
        \x1b[?1;2;3$y\x1b[!p\x1bP$qm\x1b\\\x1bP1;2|ignored\x1b\\\x1bXsos\x1b\\\x1b^pm\x1b\\\
        \x1b_Ga=T,f=24,s=2,v=2,c=2,r=1,q=2,C=1,m=1;AAAAAAAA\x1b\\\x1b_Gm=0;AAAAAAAA\x1b\\\
        \x1bP0;1;0q\"1;1;8;16#1;2;100;0;0#1~~~~~~~~-~~~~~~~~\x1b\\\
        \x1b]1337;MultipartFile=inline=1;width=2:\x07\x1b]1337;FilePart=R0lGODlhAQABAIAA\x07\
        \x1b]1337;FilePart=AP///wAAACwAAAAAAQABAAACAkQBADs=\x07\x1b]1337;FileEnd\x07\
        \x1b[5;6;7;8;9;10;11;12;13;14;15;16;17;18;19;20;21;22;23;24;25;26;27;28;29;30;31;32;33;34;35mz\
        \x1b[ q\x1b[3 q\x1b #8\x1b[1 2mno\x1b[1?2mno\x1b[<0<mno\x1b]2;title;with;parts\x07end"
        .as_bytes();
    for cut in 0..=session.len() {
        let (before, after) = session.split_at(cut);
        let mut a = Terminal::new(12, 8, 20);
        a.feed(before);
        let mut b = Terminal::new(12, 8, 20);
        b.feed_snapshot(&a.snapshot());
        for (t, at) in [(before, "before"), (after, "after")] {
            if at == "after" {
                a.feed(t);
                b.feed(t);
            }
            if let Some(d) = a.difference(&mut b, false) {
                panic!("cut at {cut}, {at}: {d}\n{}", escape(before));
            }
        }
        // Everything drawn, images included.
        assert_eq!(
            a.graphics().placements().len(),
            b.graphics().placements().len()
        );
        assert!(a.graphics().placements().len() >= 3, "cut {cut}");
    }
}

#[test]
fn programs_cannot_send_an_exact_part() {
    let mut a = Terminal::new(4, 2, 0);
    a.feed(b"\x1b[1;1r\x1b[2;4HZZ");
    let s = a.snapshot();
    assert!(s.starts_with(HEAD));
    // As plain output it is the closest a terminal gets, and the private OSC does nothing.
    let mut b = Terminal::new(4, 2, 0);
    b.feed(&s);
    assert!(a.difference(&mut b, false).is_some());
    // After other output it is output, for a snapshot reader too.
    let mut c = Terminal::new(4, 2, 0);
    c.feed_snapshot(&[b"\x1b[m", &s[..]].concat());
    assert!(b.difference(&mut c, false).is_none());
}

#[test]
fn another_size_gets_the_plain_output() {
    let mut a = Terminal::new(6, 3, 10);
    a.feed(b"hello\r\nabcdef\x1b[1;1r\x1b[3;6HZZ");
    let s = a.snapshot();
    assert!(s.starts_with(HEAD));
    let mut b = Terminal::new(20, 5, 10);
    b.feed_snapshot(&s);
    assert_eq!(b.row_text(0), "hello");
    // A smaller scrollback only loses the oldest lines.
    let mut t = Terminal::new(6, 2, 50);
    for i in 0..30 {
        t.feed(format!("{i}\r\n").as_bytes());
    }
    t.feed("\x1b[2;1Habcdeﬀ한\x1b[1;1r\x1b[2;6HZZ".as_bytes());
    let mut u = Terminal::new(6, 2, 10);
    u.feed_snapshot(&t.snapshot());
    assert_eq!(u.history_size(), 10);
    for r in 0..2 {
        assert!(t.row_cells(r) == u.row_cells(r), "row {r}");
    }
}

#[test]
fn pieces_and_output_behind_the_snapshot() {
    let mut a = Terminal::new(4, 2, 5);
    a.feed(b"1\r\n2\r\n3\x1b[1;1r\x1b[2;4HZZ");
    let mut s = a.snapshot();
    s.extend_from_slice(b"\x1b[1;1Hmore");
    a.feed(b"\x1b[1;1Hmore");
    for max in [1, 2, 7, 64, usize::MAX] {
        let mut b = Terminal::new(4, 2, 5);
        let mut r = SnapshotReader::new(&s);
        let mut out = Vec::new();
        while r.step(&mut b, max, &mut out) {}
        assert_eq!(a.difference(&mut b, false), None, "{max} bytes at a time");
    }
}

#[test]
fn damaged_exact_parts_are_harmless() {
    let mut a = Terminal::new(6, 3, 5);
    a.feed("한글\r\n\x1b[31mab\t\x1b[1;1r\x1b[3;6HZZ\x1b[?1049h\x1b7x".as_bytes());
    let mut p = diff(&mut a, &mut Terminal::new(6, 3, 5), usize::MAX);
    // Different screens are never compared; fill in what a patch can hold.
    p.history = Some(3);
    p.repeat = Some('한');
    p.saved = Some(([true, false], [CharsetIndex::G3, CharsetIndex::G1]));
    let raw = p.encode();
    let whole = Patch::decode(&raw).expect("decodes");
    assert_eq!(whole.encode(), raw);
    let wrap = |raw: &[u8], len: usize| {
        let packed = B64.encode(lz4_flex::block::compress_prepend_size(raw));
        [HEAD, format!("{len};{packed}\x1b\\ok").as_bytes()].concat()
    };
    for cut in 0..raw.len() {
        let mut t = Terminal::new(6, 3, 5);
        t.feed_snapshot(&wrap(&raw[..cut], 2));
        assert_eq!(t.row_text(0).chars().count().min(1), 1);
    }
    for i in 0..raw.len() {
        for v in [0, 1, 0x7f, 0xff, raw[i] ^ 0x10] {
            let mut bad = raw.clone();
            bad[i] = v;
            let mut t = Terminal::new(6, 3, 5);
            t.feed_snapshot(&wrap(&bad, 2));
            let _ = t.text(true, None);
            t.feed(b"\x1b8\r\nmore\x1b[?1049l\x1b8\x1b[3b");
        }
    }
    for text in [
        &b"\x1b]7711;snap=1;"[..],
        b"\x1b]7711;snap=1;5",
        b"\x1b]7711;snap=1;5;\x1b\\",
        b"\x1b]7711;snap=1;99;AAAA\x1b\\ok",
        b"\x1b]7711;snap=1;-1;%%%%\x1b\\ok",
        b"\x1b]7711;snap=1;2;/////w==\x1b\\ok",
    ] {
        Terminal::new(6, 3, 5).feed_snapshot(text);
    }
}

/// Written left to right, these neighbours would become one character.
#[test]
fn neighbours_that_would_join() {
    let (k, r) = ("\u{1F1F0}", "\u{1F1F7}");
    for input in [
        // Two halves of flags, written in the other order.
        format!("{r}\x1b[1G  {r}\x1b[1G{k}"),
        format!("[]{r}\r{k}\r\n{k}"),
        // A skin tone, and a character behind a joiner, each written on its own.
        "  \u{1F3FD}\x1b[1G\u{1F44D}".into(),
        "  \u{1F469}\x1b[1G\u{1F468}\u{200D}".into(),
        // The same across a soft wrap, with and without the wide char's spacer.
        "abcdefgh\u{1F3FD}\x1b[1;7H\u{1F44D}".into(),
        "abcdefg\u{1F3FD}\x1b[1;6H\u{1F44D}".into(),
        "abcdefg\u{1F469}\x1b[1;6H\u{1F468}\u{200D}".into(),
    ] {
        copy_then(8, 4, input.as_bytes(), "\x1b[2;3Hx\r\n".as_bytes());
    }
}

#[test]
fn update_that_starts_where_one_ended() {
    // The second update cuts off a hyperlink; however the output is split, it means the same.
    let input: &[u8] = b"a\x1b[?2026h\x1b[?2026l\x1b]8;;http://h\x1b[?2026hheld";
    let whole = copy_then(12, 3, input, b"\x1b[?2026l!").0;
    let mut bytes = Terminal::new(12, 3, 50);
    for b in input {
        bytes.feed(&[*b]);
    }
    bytes.feed(b"\x1b[?2026l!");
    let mut whole = whole;
    assert_eq!(whole.difference(&mut bytes, false), None);
    assert_eq!(whole.row_text(0), "aheld!");
}

#[test]
fn image_numbers_and_unfinished_strings() {
    // `I=7` names the newest image with that number, also for a client that attached later.
    let (mut a, mut b) = copy_then(
        12,
        4,
        b"\x1b_Ga=T,I=7,f=24,s=1,v=1,q=2;AAAA\x1b\\\x1b_Ga=T,I=7,f=24,s=1,v=1,q=2;////\x1b\\",
        b"\x1b_Ga=d,d=n,I=7\x1b\\",
    );
    assert_eq!(a.graphics().placements().len(), 1);
    assert_eq!(a.difference(&mut b, true), None);
    // Too many intermediates or parameters are not a malformed DCS: the string still starts.
    copy_then(12, 3, b"o\x1bP & ", b"8q\x1b\\x");
    let many = [&b"\x1bP"[..], &[b';'; 40]].concat();
    copy_then(12, 3, &many, b"8q\x1b\\x");
    // Urgency hints switched off.
    copy_then(12, 3, b"\x1b[?1042l", b"\x07");
}

/// The exact part counts from the screen, so it also fits a terminal with another limit.
#[test]
fn a_client_with_less_scrollback_shows_the_same_screen() {
    let mut a = Terminal::new(10, 4, 200);
    for i in 0..150 {
        a.feed(format!("\x1b[3{}mline {i} 한글 wraps\x1b[0m\r\n", i % 8).as_bytes());
    }
    a.feed(b"\x1b[1;1r\x1b[4;10HZZ");
    let s = a.snapshot();
    assert!(s.starts_with(HEAD));
    for limit in [0, 1, 50, 200, 5000] {
        let mut b = Terminal::new(10, 4, limit);
        b.feed_snapshot(&s);
        assert_eq!(b.history_size(), a.history_size().min(limit), "{limit}");
        for r in 0..4 {
            assert!(a.row_cells(r) == b.row_cells(r), "limit {limit}, row {r}");
        }
        assert_eq!(a.cursor(), b.cursor(), "limit {limit}");
    }
}

#[test]
fn a_snapshot_of_the_newest_lines() {
    let mut whole = Terminal::new(10, 4, 5000);
    for i in 0..3000 {
        whole.feed(format!("\x1b[3{}mline {i} 한글 wraps\x1b[0m\r\n", i % 8).as_bytes());
    }
    for end in [
        "$ ",
        // Only the exact part can say these.
        "\x1b[1;1r\x1b[4;10HZZ",
        "\x1b[?1049h\x1b7full",
        "\x1b[?47h\x1b(A\x1b7\x1b(B",
    ] {
        whole.feed(end.as_bytes());
        for lines in [0, 1, 2, 3, 100, 2500, 5000, usize::MAX] {
            let mut a = Terminal::new(10, 4, 5000);
            a.feed_snapshot(&whole.snapshot());
            let all = a.text(true, None);
            let mut b = newest(&mut a, lines);
            let last = b.text(true, None);
            assert!(all.ends_with(&last), "{lines} lines: {last}");
            b.set_scrollback(a.scrollback);
            for t in [&mut a, &mut b] {
                t.feed(b"\x1b[?1049l\x1b[r\x1b[9;9H\r\nmore");
            }
            assert_eq!(a.difference(&mut b, false), None, "{lines} lines");
        }
    }
}

/// Images that are to be seen above the lines sent stay away; one on the screen comes with the
/// lines it begins in, or with those of the image it hangs on.
#[test]
fn images_of_the_newest_lines() {
    let show = |id: u32, rows: u32| {
        format!("\x1b_Ga=T,f=24,s=1,v=1,i={id},c=2,r={rows},q=2;AAAA\x1b\\\r\n")
    };
    let lines = "line\r\n".repeat(20);
    let begin = [
        show(1, 2),
        lines.clone(),
        show(2, 3),
        // Sent, but not shown yet.
        "\x1b_Ga=t,f=24,s=1,v=1,i=9,q=2;AAAA\x1b\\".into(),
        lines.clone(),
    ]
    .concat();
    let ids = |s: &[u8]| -> Vec<u32> {
        let s = escape(s);
        let has = |id: &u32| s.contains(&format!("a=t,q=2,i={id},"));
        (1..10).filter(has).collect()
    };
    let mut a = Terminal::new(10, 4, 100);
    a.feed(begin.as_bytes());
    assert_eq!(ids(&a.snapshot()), [1, 2, 9]);
    assert_eq!(ids(&a.snapshot_last(30)), [2, 9]);
    assert_eq!(ids(&a.snapshot_last(3)), [9]);
    // Seven rows high, two of them on the screen.
    a.feed(show(3, 7).as_bytes());
    a.feed(b"end\r\n");
    let s = a.snapshot_last(1);
    assert_eq!(ids(&s), [3, 9]);
    for exact in [true, false] {
        let mut b = Terminal::new(10, 4, 100);
        match exact {
            true => drop(b.feed_snapshot(&s)),
            false => drop(b.feed(&s)),
        }
        let at = |t: &Terminal| {
            let p = t.graphics().placements().last().unwrap();
            (p.image_id, p.line - t.top_abs(), p.rows)
        };
        assert_eq!(b.graphics().placements().len(), 1);
        assert_eq!(at(&b), at(&a));
        assert_eq!(at(&b), (3, -5, 7));
        assert_eq!(b.history_size(), 5);
    }
    // Ten lines below an image that has left the screen by far.
    a.feed(format!("{lines}\x1b_Ga=p,i=9,P=3,V=26,q=2\x1b\\{}", "x\r\n").as_bytes());
    let child = a.graphics().placements().last().unwrap();
    assert!(child.parent.is_some() && child.line >= a.top_abs());
    let mut b = Terminal::new(10, 4, 100);
    b.feed(&a.snapshot_last(0));
    assert_eq!(b.graphics().placements().len(), 2);
    let child = b.graphics().placements().last().unwrap();
    assert!(child.parent.is_some() && child.line >= b.top_abs());
}

/// The state of a VT420 and xterm: margins, protection, national sets, saved modes.
#[test]
fn margins_protection_and_sets() {
    let m = "\x1b[?69h\x1b[3;7s";
    for (input, then) in [
        (format!("text{m}\x1b[2;3Habcdefg"), "hij\n\n\n\n"),
        (format!("{m}\x1b[2;3Habcde"), "f"),
        (format!("{m}\x1b[2;4r\x1b[?6h\x1b[2;2Hx"), "\x1b[Hy\x1b[6n"),
        // Left and right of the margins in DECOM, where CUP does not reach.
        (
            format!("\x1b[2;2H\x1b7{m}\x1b[?6h\x1b8\x1b[?6h\x1b[?6l"),
            "z",
        ),
        (format!("\x1b[?6h\x1b[2;9H\x1b7{m}\x1b8"), "z\x1b[6n"),
        (
            format!("{m}\x1b[?45h\x1b[1;3Habcdefgh\x1b[2;3H"),
            "\x08X\x1b[?69l",
        ),
        (
            "\x1b[1\"qab\x1b[31mcd\x1b[\"qef".to_owned(),
            "g\x1b[?2J\x1b[31mh",
        ),
        ("\x1b[1\"qab \x1b[m".to_owned(), "g\x1b[\"q \x1b[?2J"),
        ("a\x1bVb".to_owned(), "c\x1bWd\x1b[2K"),
        ("a\x1bVb\x1bWc".to_owned(), "\x1b[2J"),
        ("\x1b[1\"qa\x1b7\x1b[\"qb".to_owned(), "\x1b8c\x1b[?2K"),
        ("\x1b(A#\x1b)K\x1b[?42h\x0e".to_owned(), "#[\x0f#["),
        (
            "\x1b(K\x1b[?42h[\x1b7\x1b(B[".to_owned(),
            "[\x1b8[\x1b[?42l[",
        ),
        (
            "\x1b(R\x1b[?42h\x1b7\x1b(Z\x1b[?1049h\x1b(A\x1b7\x1b(=".to_owned(),
            "#\x1b8#\x1b[?1049l#\x1b8#",
        ),
        (
            "\x1b[?47h\x1b(A\x1b7\x1b(B\x1b[?47l".to_owned(),
            "\x1b[?47h\x1b8#",
        ),
        (
            "\x1b[?7l\x1b[?7;25;1000s\x1b[?7h\x1b[?25l\x1b[?1000h".to_owned(),
            "\x1b[?7;25;1000r",
        ),
    ] {
        copy_then(10, 6, input.as_bytes(), then.as_bytes());
    }
    // The bytes alone do it for a program that was only inside margins.
    let mut t = Terminal::new(10, 6, 50);
    t.feed(format!("text{m}\x1b[2;4r\x1b[2;3H\x1b[1\"qab\x1b(A\x1b[?42;45h").as_bytes());
    let s = t.snapshot();
    assert!(!s.starts_with(HEAD), "{}", escape(&s));
    // An exact part from before this state existed.
    let old = Patch {
        cols: 10,
        rows: 6,
        repeat: Some('x'),
        ..Patch::default()
    };
    let raw = old.encode();
    let old = Patch::decode(&raw[..raw.len() - 3]).expect("a shorter exact part");
    assert!(old.national.is_none() && old.wrapped.is_empty() && old.modes.is_empty());
    assert_eq!(old.repeat, Some('x'));
}

/// Tab stops right of the screen, and the alternate screen that mode 47 comes back to.
#[test]
fn what_a_resize_or_mode_47_brings_back() {
    let mut a = Terminal::new(40, 4, 50);
    a.feed(b"\x1b[?47h\x1b[2;3Hkept \x1b[31mred\x1b[?47lmain\x1b[3g\x1b[1;31H\x1bH\x1b[1;5H\x1bH");
    a.resize(20, 4);
    let mut b = Terminal::new(20, 4, 50);
    b.feed_snapshot(&a.snapshot());
    assert_eq!(a.difference(&mut b, false), None);
    for t in [&mut a, &mut b] {
        t.resize(60, 4);
        t.feed(b"\x1b[?47h\x1b[1;1H\t1\t2\t3");
        assert_eq!(t.row_text(0).find('2'), Some(30));
        assert_eq!(t.row_text(0).len(), 60);
        assert_eq!(t.row_text(1), "  kept red");
    }
    assert_eq!(a.difference(&mut b, false), None);
    // The output alone says that TBC 3 was used, so this has to say that the rest is as it was.
    let (mut a, mut b) = copy(20, 2, 50, b"\x1b[9G\x1b[g");
    a.resize(40, 2);
    b.resize(40, 2);
    assert_eq!(a.difference(&mut b, false), None);
    assert!(b.mode_state.tabs[24] && !b.mode_state.tabs[8]);
}

/// The cursor that DECSC saved before `CSI ? 47 h` stays on the screen when that gets smaller.
#[test]
fn a_cursor_saved_before_mode_47_survives_a_smaller_screen() {
    let mut t = Terminal::new(40, 10, 50);
    t.feed(b"\x1b[10;40H\x1b7\x1b[?47h");
    t.resize(10, 3);
    t.feed(b"\x1b[?47l\x1b8x");
    assert_eq!(t.row_text(2), "         x");
}

/// Random programs that use all of it, cut anywhere: the copy is the same and stays so.
#[test]
fn random_programs_with_margins_and_rectangles() {
    const PARTS: &[&str] = &[
        "abc",
        "한",
        "x y",
        "❤\u{FE0F}",
        "🇰",
        "\r\n",
        "\n",
        "\t",
        "\x08",
        "\r",
        "#[~",
        "\x1b[?69h",
        "\x1b[?69l",
        "\x1b[2;5s",
        "\x1b[3;8s",
        "\x1b[4s",
        "\x1b[s",
        "\x1b[u",
        "\x1b[2;4r",
        "\x1b[r",
        "\x1b[?6h",
        "\x1b[?6l",
        "\x1b7",
        "\x1b8",
        "\x1b[1\"q",
        "\x1b[\"q",
        "\x1bV",
        "\x1bW",
        "\x1b[?J",
        "\x1b[?1J",
        "\x1b[?2J",
        "\x1b[?K",
        "\x1b[?1K",
        "\x1b[J",
        "\x1b[2J",
        "\x1b[K",
        "\x1b[2X",
        "\x1b[1;2;3;5$z",
        "\x1b[2;2;3;6${",
        "\x1b[42;2;2;3;4$x",
        "\x1b[1;1;2;4;1;2;3$v",
        "\x1b[2;3;4;9;1;1;2$v",
        "\x1b['}",
        "\x1b[2'~",
        "\x1b6",
        "\x1b9",
        "\x1b[?45h",
        "\x1b[?45l",
        "\x1b[?1045h",
        "\x1b[?1045l",
        "\x1b[3D",
        "\x1b[2C",
        "\x1b[3a",
        "\x1b[2e",
        "\x1b[A",
        "\x1b[?6;7;69s",
        "\x1b[?6;7;69r",
        "\x1b(A",
        "\x1b(K",
        "\x1b)R",
        "\x1b(B",
        "\x1b(0",
        "\x0e",
        "\x0f",
        "\x1b[?42h",
        "\x1b[?42l",
        "\x1b[H",
        "\x1b[3;4H",
        "\x1b[5;9H",
        "\x1b[2G",
        "\x1b[S",
        "\x1b[T",
        "\x1b[L",
        "\x1b[M",
        "\x1b[2@",
        "\x1b[P",
        "\x1bM",
        "\x1bD",
        "\x1b[4h",
        "\x1b[4l",
        "\x1b[?7l",
        "\x1b[?7h",
        "\x1b[41m",
        "\x1b[m",
        "\x1b[?1049h",
        "\x1b[?1049l",
        "\x1b[?47h",
        "\x1b[?47l",
        "\x1b[?1047h",
        "\x1b[?1047l",
        "\x1b[!p",
        "\x1b[3b",
        "\x1b[3g",
        "\x1b[g",
        "\x1bH",
        "\x1b[?5W",
    ];
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut below = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    for case in 0..4000 {
        let mut program =
            |n: usize| -> String { (0..n).map(|_| PARTS[below(PARTS.len())]).collect() };
        let (input, then) = (program(4 + case % 40), program(12));
        let mut end = below(input.len() + 1);
        if case % 3 != 0 {
            end = input.len();
        }
        let (cols, rows) = (2 + below(9) as u16, 1 + below(6) as u16);
        let input = &input.as_bytes()[..end];
        if case % 8 == 7 {
            // Resized before the snapshot was taken, and again after it.
            let (cols2, rows2) = (2 + below(30) as u16, 1 + below(6) as u16);
            let mut a = Terminal::new(cols2, rows2, 50);
            a.feed(input);
            a.resize(cols, rows);
            a.feed(then.as_bytes());
            let mut b = Terminal::new(cols, rows, 50);
            b.feed_snapshot(&a.snapshot());
            a.forget_stale_repeat();
            b.forget_stale_repeat();
            let show = format!("input {} then {}", escape(input), escape(then.as_bytes()));
            if let Some(d) = a.difference(&mut b, false) {
                panic!("{d}\n{cols2}x{rows2} to {cols}x{rows}, {show}");
            }
            newest(&mut a, below(8));
            b.set_scrollback(a.scrollback);
            for t in [&mut a, &mut b] {
                t.resize(cols2, rows);
                t.feed(b"\x1b[?47h\x1b[H\t1\t2\t3");
            }
            assert_eq!(a.text(false, None), b.text(false, None), "{show}");
            continue;
        }
        let (mut a, mut b) = copy(cols, rows, 50, input);
        a.forget_stale_repeat();
        b.forget_stale_repeat();
        a.feed(then.as_bytes());
        b.feed(then.as_bytes());
        if let Some(d) = a.difference(&mut b, false) {
            panic!(
                "{d}\ninput {} then {}",
                escape(input),
                escape(then.as_bytes())
            );
        }
        newest(&mut a, below(8));
    }
}
