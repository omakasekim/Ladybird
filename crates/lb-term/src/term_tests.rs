//! Tests of the Terminal wrapper (events, blocks, absolute lines, reading API).
use super::*;

#[test]
fn events_from_feed() {
    let mut t = Terminal::new(80, 24, 1000);
    let ev = t.feed(b"\x1b]2;my title\x07\x1b]7;file://h/tmp/a%20b\x07\x07\x1b]52;c;aGVsbG8=\x07\x1b]9;hi\x07\x1b[c");
    assert!(ev.contains(&TermEvent::Title("my title".into())), "{ev:?}");
    assert!(ev.contains(&TermEvent::Cwd("/tmp/a b".into())));
    assert!(ev.contains(&TermEvent::Bell));
    assert!(ev.contains(&TermEvent::ClipboardSet("hello".into())));
    assert!(ev.contains(&TermEvent::Notify {
        title: String::new(),
        body: "hi".into()
    }));
    assert!(
        ev.iter()
            .any(|e| matches!(e, TermEvent::Reply(r) if r.starts_with(b"\x1b[?"))),
        "{ev:?}"
    );
    assert_eq!(t.title(), "my title");
    // OSC 52 read is never answered.
    let ev = t.feed(b"\x1b]52;c;?\x07");
    assert!(ev.is_empty(), "{ev:?}");
    // GUI mirror: no replies.
    t.set_replies(false);
    assert!(t.feed(b"\x1b[c\x1b[6n").is_empty());
    // Plain output: no events, no allocation.
    t.set_replies(true);
    let ev = t.feed(b"hello world\r\n");
    assert!(ev.is_empty() && ev.capacity() == 0);
}

#[test]
fn colour_query_uses_query_colors() {
    let mut t = Terminal::new(10, 2, 0);
    let q = QueryColors {
        bg: [0x12, 0x34, 0x56],
        ..QueryColors::default()
    };
    t.set_query_colors(q);
    let ev = t.feed(b"\x1b]11;?\x07");
    assert_eq!(
        ev,
        vec![TermEvent::Reply(b"\x1b]11;rgb:1212/3434/5656\x07".to_vec())]
    );
}

#[test]
fn modify_other_keys_and_kitty_modes() {
    let mut t = Terminal::new(10, 2, 0);
    t.feed(b"\x1b[>4;2m\x1b[>5u");
    let m = t.modes();
    assert_eq!(m.modify_other_keys, 2);
    assert_eq!(m.kitty_flags, 5);
    let ev = t.feed(b"\x1b[?u");
    assert!(
        ev.contains(&TermEvent::Reply(b"\x1b[?5u".to_vec())),
        "{ev:?}"
    );
    t.feed(b"\x1b[<u");
    assert_eq!(t.modes().kitty_flags, 0);
}

#[test]
fn blocks_from_osc133() {
    let mut t = Terminal::new(40, 5, 1000);
    let mut ev = Vec::new();
    t.feed_into(
        b"\x1b]133;A\x07$ \x1b]133;B\x07echo hi\r\n\x1b]133;C\x07hi\r\nthere\r\n\x1b]133;D;0\x07",
        &mut ev,
    );
    assert_eq!(
        ev,
        vec![
            TermEvent::Prompt,
            TermEvent::CommandStart { block: 0 },
            TermEvent::CommandEnd {
                block: 0,
                exit_code: Some(0)
            }
        ]
    );
    t.feed(
        b"\x1b]133;A\x07$ \x1b]133;B\x07false\r\n\x1b]133;C\x07\x1b]133;D;1\x07\x1b]133;A\x07$ ",
    );
    let b = t.blocks();
    assert_eq!(b.len(), 3, "{b:?}");
    assert_eq!(b[0].command.as_deref(), Some("echo hi"));
    assert_eq!(
        (b[0].prompt_line, b[0].output_start, b[0].output_end),
        (0, 1, Some(2))
    );
    assert_eq!(t.block_output(0).as_deref(), Some("hi\nthere"));
    assert_eq!(b[1].exit_code, Some(1));
    assert_eq!(b[1].command.as_deref(), Some("false"));
    assert_eq!(t.block_output(1).as_deref(), Some(""));
    assert_eq!(b[2].output_end, None);
    assert!(t.has_shell_integration());
    // Lots of output: absolute lines survive scrolling, even with a full scrollback.
    let mut small = Terminal::new(20, 3, 10);
    small.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07seq\r\n\x1b]133;C\x07");
    for i in 0..100 {
        small.feed(format!("{i}\r\n").as_bytes());
    }
    small.feed(b"\x1b]133;D;0\x07");
    let blk = &small.blocks()[0];
    assert_eq!(blk.output_start, 1);
    assert_eq!(blk.output_end, Some(100));
    assert_eq!(small.cursor_abs_line(), 101);
    assert_eq!(small.first_abs_line(), 101 - 2 - 10);
    assert_eq!(small.text_abs(100, 100), "99");
    // Long wrapped lines when full also count.
    small.feed(&[b'x'; 200]);
    assert_eq!(small.cursor_abs_line(), 110);
    assert_eq!(small.text_abs(101, 110), "x".repeat(200));
    small.feed(b"y");
    assert_eq!(small.cursor_abs_line(), 111);
    assert_eq!(small.text_abs(101, 111), format!("{}y", "x".repeat(200)));
}

#[test]
fn reading_api() {
    let mut t = Terminal::new(10, 3, 100);
    t.feed("a\x1b[1;31mb\x1b[0m한\x1b]8;;https://x.y\x1b\\L\x1b]8;;\x1b\\".as_bytes());
    let cells: Vec<CellView> = t.row(0).collect();
    assert_eq!(cells.len(), 10);
    assert_eq!(cells[1].fg, Color::Indexed(1));
    assert!(cells[1].flags.contains(CellFlags::BOLD));
    assert!(cells[2].flags.contains(CellFlags::WIDE_CHAR));
    assert!(cells[3].is_spacer());
    assert_eq!(t.hyperlink_at(0, 4).as_deref(), Some("https://x.y"));
    assert_eq!(t.row_text(0), "ab한L");
    let c = t.cursor();
    assert_eq!((c.col, c.row, c.visible), (5, Some(0), true));
    t.feed(b"\x1b[?25l\x1b[6 q");
    let c = t.cursor();
    assert!(!c.visible);
    assert_eq!(c.shape, CursorShape::Beam);
    // Selection.
    t.selection_start(SelectionKind::Simple, 0, 0, false);
    t.selection_update(0, 1, true);
    assert_eq!(t.selection_text().as_deref(), Some("ab"));
    assert!(
        t.selection_rect()
            .is_some_and(|r| r.contains(0, 1) && !r.contains(0, 2))
    );
    // Damage then reset.
    assert!(matches!(t.damage(), Damage::Full));
    t.reset_damage();
    t.feed(b"\r\n\r\nz");
    match t.damage() {
        Damage::Partial(it) => assert!(it.map(|(r, _, _)| r).any(|r| r == 2)),
        Damage::Full => {}
    }
    t.reset_damage();
    // Scrolling.
    for i in 0..20 {
        t.feed(format!("\r\n{i}").as_bytes());
    }
    t.scroll(5);
    assert_eq!(t.display_offset(), 5);
    assert_eq!(t.cursor().row, None);
    assert_eq!(t.viewport_to_abs(0), t.cursor_abs_line() - 2 - 5);
    t.scroll_to_bottom();
    assert_eq!(t.display_offset(), 0);
    t.scroll_to_abs_line(3);
    assert_eq!(t.viewport_to_abs(0), 3);
    assert_eq!(t.abs_line_to_viewport(4), Some(1));
}

#[test]
fn sync_update_is_visible_and_snapshotted() {
    let mut t = Terminal::new(10, 3, 0);
    t.feed(b"\x1b[?2026hab");
    assert!(t.in_sync_update());
    assert!(t.sync_deadline().is_some());
    let snap = t.snapshot();
    // The output held back comes with it: it is not on the screen yet.
    assert!(snap.ends_with(b"\x1b[?2026hab"));
    let mut u = Terminal::new(10, 3, 0);
    u.feed(&snap);
    for t in [&mut t, &mut u] {
        assert_eq!(t.row_text(0), "");
        t.feed(b"\x1b[?2026l");
        assert!(!t.in_sync_update());
        assert_eq!(t.row_text(0), "ab");
    }
}

#[test]
fn snapshot_basic_round_trip() {
    let mut a = Terminal::new(20, 4, 100);
    a.feed("hello \x1b[38;2;1;2;3;48;5;200mcolour\x1b[0m\r\n한국어 wide\r\n".as_bytes());
    for i in 0..10 {
        a.feed(format!("line {i}\r\n").as_bytes());
    }
    a.feed(b"\x1b[?2004h\x1b[?1049h\x1b[2;3Hin alt\x1b[?1006h\x1b[?1002h");
    let snap = a.snapshot();
    let mut b = Terminal::new(20, 4, 100);
    b.feed(&snap);
    assert_eq!(b.text(true, None), a.text(true, None));
    assert_eq!(b.mode(), a.mode());
    assert_eq!(b.cursor(), a.cursor());
    assert_eq!(b.snapshot(), a.snapshot());
    // Back on the primary screen, history matches too.
    a.feed(b"\x1b[?1049l");
    b.feed(b"\x1b[?1049l");
    assert_eq!(b.text(true, None), a.text(true, None));
    assert_eq!(a.history_size(), b.history_size());
    // Snapshot is reasonably small: about the size of the text.
    assert!(snap.len() < 600, "{}", snap.len());
}

#[test]
fn text_capture() {
    let mut t = Terminal::new(10, 3, 100);
    t.feed(b"one\r\ntwo\r\nthree\r\nfour\r\n0123456789abc");
    assert_eq!(t.text(true, None), "one\ntwo\nthree\nfour\n0123456789abc");
    assert_eq!(t.text(false, None), "four\n0123456789abc");
    assert_eq!(t.text(true, Some(2)), "four\n0123456789abc");
    let mut tail = Vec::new();
    t.screen_tail(5, &mut tail);
    assert_eq!(tail, vec!["four", "0123456789", "abc"]);
}

#[test]
fn reset_and_resize() {
    let mut t = Terminal::new(10, 3, 100);
    t.feed(b"abc");
    t.resize(5, 2);
    assert_eq!((t.cols(), t.rows()), (5, 2));
    t.reset();
    assert_eq!(t.text(true, None), "");
    assert_eq!((t.cols(), t.rows()), (5, 2));
}

#[test]
fn terminal_is_send() {
    fn assert_send<T: Send>() {}
    assert_send::<Terminal>();
    assert_send::<status::StatusTracker>();
    assert_send::<search::Search>();
}

#[test]
fn block_lines_stay_exact_when_history_full() {
    let mut t = Terminal::new(200, 50, 300);
    let mut s = String::new();
    for line in 0..2000usize {
        if line % 20 == 0 {
            s.push_str(
                [
                    "\x1b]133;A\x07",
                    "\x1b]133;B\x07",
                    "\x1b]133;C\x07",
                    "\x1b]133;D;0\x07",
                ][(line / 20) % 4],
            );
        }
        s.push_str(&format!(
            "item {line:06}: \x1b]8;;https://e.com/{line}\x1b\\x\x1b]8;;\x1b\\ ok\r\n"
        ));
    }
    t.feed(s.as_bytes());
    let blocks = t.blocks();
    let last = blocks
        .iter()
        .rev()
        .find(|b| b.output_end.is_some())
        .cloned()
        .unwrap_or_else(|| panic!("no blocks"));
    let cmd = last.command.unwrap_or_default();
    assert!(
        cmd.len() < 600,
        "command text spans too much: {} bytes",
        cmd.len()
    );
    assert!(cmd.starts_with("item"), "{cmd}");
    let first = t.text_abs(last.output_start, last.output_start);
    assert!(first.starts_with("item"), "{first}");
}

#[test]
fn clear_history_single_call_leaves_no_history() {
    let mut t = Terminal::new(20, 4, 1000);
    for i in 0..50 {
        t.feed(format!("line {i}\r\n").as_bytes());
    }
    assert!(t.history_size() > 0);
    t.clear_history();
    assert_eq!(t.history_size(), 0);
    assert_eq!(t.text(true, None).trim(), "");
    // Numbering stays monotonic: new output gets lines after the old ones.
    let before = t.cursor_abs_line();
    t.feed(b"x\r\n");
    assert!(t.cursor_abs_line() > before);
}

#[test]
fn ed3_drops_blocks_whose_lines_were_cleared() {
    let mut t = Terminal::new(30, 4, 1000);
    t.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07false\r\n\x1b]133;C\x07oops\r\n\x1b]133;D;1\x07");
    for _ in 0..10 {
        t.feed(b"more\r\n");
    }
    t.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07clear\r\n\x1b]133;C\x07");
    assert_eq!(t.blocks().len(), 2);
    // What `clear` prints: home, ED 2, ED 3.
    t.feed(b"\x1b[H\x1b[2J\x1b[3J\x1b]133;D;0\x07\x1b]133;A\x07$ ");
    let b = t.blocks();
    assert!(b.iter().all(|b| b.exit_code != Some(1)), "{b:?}");
    let first = t.first_abs_line();
    assert!(
        b.iter().all(|b| b.output_end.is_none_or(|e| e >= first)),
        "{b:?}"
    );
    // The new prompt is on screen.
    let last = b.last().map(|b| b.prompt_line);
    assert_eq!(last.and_then(|l| t.abs_line_to_viewport(l)), Some(0));
}

#[test]
fn block_space_prefixed_and_lookup() {
    let mut t = Terminal::new(80, 10, 100);
    t.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07 secret-cmd\r\n\x1b]133;C\x07out\r\n\x1b]133;D;0\x07");
    t.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07echo hi\r\n\x1b]133;C\x07hi\r\n\x1b]133;D;3\x07");
    let v = t.blocks();
    assert_eq!(v.len(), 2, "{v:?}");
    assert!(v[0].space_prefixed);
    assert_eq!(v[0].command.as_deref(), Some("secret-cmd"));
    assert!(!v[1].space_prefixed);
    let b = t.block(v[1].id).expect("block by id");
    assert_eq!(b.exit_code, Some(3));
    assert!(t.block(9999).is_none());
}

#[test]
fn for_each_line_abs_joins_wraps_and_chunks() {
    let mut t = Terminal::new(10, 5, 1000);
    let mut s = String::new();
    for i in 0..50 {
        s.push_str(&format!("line{i:03}\r\n"));
    }
    s.push_str("abcdefghijKLMNOPQRSTuv\r\n"); // 22 chars: wraps over 3 rows
    s.push_str("tail\r\n");
    t.feed(s.as_bytes());
    let first = t.first_abs_line();
    let mut all = Vec::new();
    let mut at = first;
    let last = t.cursor_abs_line();
    // Small chunks: lines are never split across chunks.
    while at <= last {
        at = t.for_each_line_abs(at, at + 6, |l, txt| all.push((l, txt.to_string())));
    }
    let texts: Vec<&str> = all.iter().map(|(_, t)| t.as_str()).collect();
    assert!(texts.contains(&"line000"), "{texts:?}");
    assert!(texts.contains(&"abcdefghijKLMNOPQRSTuv"), "{texts:?}");
    assert!(texts.contains(&"tail"));
    let (l, _) = all.iter().find(|(_, t)| t == "line007").unwrap();
    assert_eq!(*l, first + 7);
    let (wl, _) = all.iter().find(|(_, t)| t.starts_with("abc")).unwrap();
    let (tl, _) = all.iter().find(|(_, t)| t == "tail").unwrap();
    assert_eq!(tl - wl, 3);
}

/// Scrolled back while a program scrolls a region below a fixed header: nothing enters the
/// history, so the view must not move (it used to, in the end past the history: a panic).
#[test]
fn view_stays_while_a_lower_region_scrolls() {
    for alternate in [false, true] {
        let mut t = Terminal::new(20, 6, 100);
        for i in 0..30 {
            t.feed(format!("line {i}\r\n").as_bytes());
        }
        t.scroll(10);
        let (offset, seen) = (t.display_offset(), t.row_text(0));
        assert_eq!(offset, 10);
        if alternate {
            t.feed(b"\x1b[?1049h\x1b[2;5r\x1b[5;1H");
            for i in 0..200 {
                t.feed(format!("\r\napp {i}").as_bytes());
            }
            t.feed(b"\x1b[r\x1b[?1049l");
        } else {
            t.feed(b"\x1b[2;5r\x1b[5;1H");
            for i in 0..200 {
                t.feed(format!("\r\napp {i}").as_bytes());
            }
            assert_eq!(t.display_offset(), offset);
            assert_eq!(t.row_text(0), seen);
        }
        for r in 0..6 {
            t.row_text(r);
        }
        assert!(t.display_offset() <= t.history_size());
        // Lines that do enter the history still carry the view along.
        t.scroll_to_bottom();
        t.feed(b"\x1b[r\x1b[6;1H");
        t.scroll(3);
        let seen = t.row_text(0);
        t.feed(b"\r\nnew\r\nnew");
        assert_eq!(t.row_text(0), seen);
        assert_eq!(t.display_offset(), 5);
    }
}

/// Block selections dragged in every direction, also within one column.
#[test]
fn block_selection_in_every_direction() {
    let mut t = Terminal::new(10, 4, 10);
    t.feed(b"abcdef\r\nghijkl\r\nmnopqr");
    for (from, to) in [
        ((0, 1), (2, 3)),
        ((2, 3), (0, 1)),
        ((2, 1), (0, 3)),
        ((0, 3), (2, 1)),
    ] {
        // The halves that take in both columns whole.
        let right = |a: (usize, usize), b: (usize, usize)| a.1 > b.1;
        t.selection_start(SelectionKind::Block, from.0, from.1, right(from, to));
        t.selection_update(to.0, to.1, right(to, from));
        assert_eq!(
            t.selection_text().as_deref(),
            Some("bcd\nhij\nnop"),
            "{from:?} {to:?}"
        );
        assert!(t.selection_rect().is_some());
    }
    for (a, b) in [(false, true), (true, false), (false, false), (true, true)] {
        for (from, to) in [(2, 0), (0, 2), (1, 1)] {
            t.selection_start(SelectionKind::Block, from, 2, a);
            t.selection_update(to, 2, b);
            let (text, rect) = (t.selection_text(), t.selection_rect());
            if a == b {
                assert!(text.is_none_or(|t| t.trim().is_empty()), "{from} {to} {a}");
            } else {
                let rows = from.max(to) - from.min(to) + 1;
                assert_eq!(text.map(|t| t.lines().count()), Some(rows), "{from} {to}");
                assert!(rect.is_some());
            }
        }
    }
}

/// Rows recycled after a change of width come back blank, not with an old line's colours.
#[test]
fn no_old_colours_after_a_width_change() {
    for (before, after) in [(10, 24), (24, 10)] {
        let mut t = Terminal::new(before, 4, 6);
        for _ in 0..20 {
            t.feed(b"\x1b[41mred text that wraps around\x1b[K\x1b[0m\r\n");
        }
        t.resize(after, 4);
        for _ in 0..20 {
            t.feed(b"x\r\n");
        }
        for r in 0..3 {
            let cells = t.row_cells(r);
            assert_eq!(cells[0].c, 'x');
            let blank = &Cell::default();
            assert!(cells[1..].iter().all(|c| c == blank), "row {r}");
        }
    }
}

/// A wider screen can leave the cursor in column 0 with a wrap pending. The character that wraps
/// there scrolls a full scrollback like any other, and must be counted.
#[test]
fn lines_are_counted_after_a_wrap_pending_in_column_0() {
    for c in ["x", "한"] {
        // The second has room, so nothing is dropped and its count is right by itself.
        let mut full = Terminal::new(2, 1, 8);
        let mut roomy = Terminal::new(2, 1, 1000);
        for t in [&mut full, &mut roomy] {
            for i in 0..20 {
                t.feed(format!("{i}\r\n").as_bytes());
            }
            t.feed(b"aaaaaa");
            t.resize(3, 1);
        }
        let before = (full.cursor_abs_line(), roomy.cursor_abs_line());
        assert!(full.term().grid().cursor.input_needs_wrap);
        assert_eq!(full.term().grid().cursor.point.column.0, 0);
        for t in [&mut full, &mut roomy] {
            t.feed(c.as_bytes());
        }
        assert_eq!(roomy.cursor_abs_line() - before.1, 1, "{c}");
        assert_eq!(full.cursor_abs_line() - before.0, 1, "{c}");
    }
}

/// A selection that ends on the blank a wrapped wide char left in the last column.
#[test]
fn selection_ending_before_a_wrapped_wide_char() {
    let mut t = Terminal::new(4, 5, 10);
    t.feed("up\r\nabc한\u{301}글\r\nend".as_bytes());
    for (kind, want) in [
        (SelectionKind::Simple, "bc한\u{301}"),
        (SelectionKind::Block, "bc한\u{301}"),
    ] {
        t.selection_start(kind, 1, 1, false);
        t.selection_update(1, 3, true);
        assert_eq!(t.selection_text().as_deref(), Some(want), "{kind:?}");
    }
    // Only the blank, and from the line above.
    t.selection_start(SelectionKind::Simple, 1, 3, false);
    t.selection_update(1, 3, true);
    assert_eq!(t.selection_text().as_deref(), Some("한\u{301}"));
    t.selection_start(SelectionKind::Simple, 0, 0, false);
    t.selection_update(1, 3, true);
    assert_eq!(t.selection_text().as_deref(), Some("up\nabc한\u{301}"));
    // Past it nothing is added twice.
    t.selection_start(SelectionKind::Simple, 1, 0, false);
    t.selection_update(2, 3, true);
    assert_eq!(t.selection_text().as_deref(), Some("abc한\u{301}글"));
    t.selection_start(SelectionKind::Lines, 1, 0, false);
    t.selection_update(1, 3, true);
    assert_eq!(t.selection_text().as_deref(), Some("abc한\u{301}글\n"));
    // On the oldest line stored there is no line above.
    let mut t = Terminal::new(4, 2, 1);
    t.feed("zzzz\r\nyyyy\r\nabc한".as_bytes());
    t.feed("\r\n".as_bytes());
    t.scroll_to_top();
    assert_eq!(t.row_text(0), "abc");
    t.selection_start(SelectionKind::Simple, 0, 0, false);
    t.selection_update(0, 3, true);
    assert_eq!(t.selection_text().as_deref(), Some("abc한"));
}

/// A decomposed syllable is one wide cell: selecting it takes all of it, and the text stays as printed.
#[test]
fn decomposed_text_is_selected_whole_and_copied_as_printed() {
    let han = "\u{1112}\u{1161}\u{11ab}";
    let mut t = Terminal::new(10, 2, 10);
    t.feed(format!("{han}\u{1100}\u{1173}\u{11af}e\u{301}x").as_bytes());
    assert_eq!(t.cursor().col, 6);
    for (from, to, want) in [(0, 0, han), (1, 1, han), (4, 4, "e\u{301}")] {
        t.selection_start(SelectionKind::Simple, 0, from, false);
        t.selection_update(0, to, true);
        assert_eq!(t.selection_text().as_deref(), Some(want), "{from} to {to}");
    }
}
