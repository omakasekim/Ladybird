use std::cell::RefCell;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::{CharsetIndex, StandardCharset};

use super::*;
use crate::Terminal;

fn round_trip(cols: u16, rows: u16, scrollback: usize, input: &[u8]) -> (Terminal, Terminal) {
    let mut a = Terminal::new(cols, rows, scrollback);
    a.feed(input);
    let snap = a.snapshot();
    let mut b = Terminal::new(cols, rows, scrollback);
    b.feed(&snap);
    (a, b)
}

fn assert_same_screen(a: &Terminal, b: &Terminal, ctx: &str) {
    assert_eq!(a.cursor(), b.cursor(), "{ctx}: cursor mismatch");
    assert_eq!(
        a.text(true, None),
        b.text(true, None),
        "{ctx}: text mismatch"
    );
    let rows = a.rows() as usize;
    let cols = a.cols() as usize;
    for r in 0..rows {
        let ra = a.row_cells(r);
        let rb = b.row_cells(r);
        assert_eq!(ra.len(), cols);
        assert_eq!(rb.len(), cols);
        for c in 0..cols {
            assert_eq!(ra[c].c, rb[c].c, "{ctx}: char diff at ({r},{c})");
            assert_eq!(ra[c].fg, rb[c].fg, "{ctx}: fg diff at ({r},{c})");
            assert_eq!(ra[c].bg, rb[c].bg, "{ctx}: bg diff at ({r},{c})");
            assert_eq!(ra[c].flags, rb[c].flags, "{ctx}: flags diff at ({r},{c})");
        }
    }
}

#[test]
fn saved_cursor_primary_position_pen_and_charsets() {
    let input = concat!(
        "hello\r\nworld",
        // Move to (2, 4), set bold + red fg + blue bg + G0 DEC graphics, save cursor (ESC 7).
        "\x1b[2;4H\x1b[1;31;44m\x1b(0\x1b7",
        // Change position, pen, charset to default so current cursor differs from saved.
        "\x1b(B\x1b[0m\x1b[4;10Hafter",
    );
    let (mut a, mut b) = round_trip(30, 8, 50, input.as_bytes());
    assert_same_screen(&a, &b, "before DECRC");

    // Restore saved cursor (ESC 8) and write 'q' (becomes '─' if DEC graphics restored).
    a.feed(b"\x1b8q");
    b.feed(b"\x1b8q");
    assert_same_screen(&a, &b, "after DECRC + q");
    assert_eq!(a.row_cells(1)[3].c, '─');
    assert_eq!(b.row_cells(1)[3].c, '─');
}

#[test]
fn saved_cursor_primary_csi_s_and_pending_wrap() {
    let input = concat!(
        "0123456789", // pending wrap at col 9, row 0
        "\x1b[32m",   // green fg
        "\x1b[s",     // save cursor with pending wrap
        "\x1b[0m\x1b[3;2Hok",
    );
    let (mut a, mut b) = round_trip(10, 6, 50, input.as_bytes());
    assert_eq!(
        a.term().grid().saved_cursor.input_needs_wrap,
        b.term().grid().saved_cursor.input_needs_wrap
    );
    a.feed(b"\x1b[uX");
    b.feed(b"\x1b[uX");
    assert_same_screen(&a, &b, "after CSI u + wrap");
    // X must wrap onto row 1, col 0.
    assert_eq!(b.row_cells(1)[0].c, 'X');
}

#[test]
fn saved_cursor_alt_screen_and_primary_via_1049() {
    let input = concat!(
        "prim1\r\nprim2",
        "\x1b[2;3H\x1b[33m\x1b)0", // primary cursor at (2,3), yellow, G1=DEC
        "\x1b[?1049h",             // saves primary cursor and enters alt
        "ALT SCREEN\r\nrow2",
        "\x1b[3;5H\x1b[1;36m\x1b(0\x1b7", // save alt cursor (3,5), bold cyan, G0=DEC
        "\x1b(B\x1b[0m\x1b[5;2Hedit",
    );
    let (mut a, mut b) = round_trip(30, 8, 50, input.as_bytes());
    assert_same_screen(&a, &b, "alt before DECRC");

    // Restore alt saved cursor and write 'q'.
    a.feed(b"\x1b8q");
    b.feed(b"\x1b8q");
    assert_same_screen(&a, &b, "alt after DECRC + q");
    assert_eq!(b.row_cells(2)[4].c, '─');

    // Leave alt screen; primary cursor AND primary saved cursor must match.
    a.feed(b"\x1b[?1049l");
    b.feed(b"\x1b[?1049l");
    assert_same_screen(&a, &b, "primary after 1049l");
    assert_eq!(
        a.term().grid().saved_cursor.point,
        b.term().grid().saved_cursor.point
    );
    assert_eq!(
        a.term().grid().saved_cursor.charsets,
        b.term().grid().saved_cursor.charsets
    );
    // Check primary cursor G1=DEC was preserved through 1049h/l.
    a.feed(b"\x0eq");
    b.feed(b"\x0eq");
    assert_same_screen(&a, &b, "primary after SO + q");
    assert_eq!(b.row_cells(1)[2].c, '─');
}

#[test]
fn scroll_region_round_trip_primary_and_alt() {
    let body = concat!(
        "r1\r\nr2\r\nr3\r\nr4\r\nr5\r\nr6",
        "\x1b[2;4r", // region rows 2..=4 (0-based 1..4)
        "\x1b[4;1H", // bottom of region
    );
    // Primary
    let (mut a, mut b) = round_trip(20, 6, 50, body.as_bytes());
    assert_eq!(a.mode_state.scroll_region, b.mode_state.scroll_region);
    assert_eq!(b.mode_state.scroll_region, 1..4);
    a.feed(b"\nscrolled");
    b.feed(b"\nscrolled");
    assert_same_screen(&a, &b, "primary scroll region");
    assert_eq!(b.row_text(0), "r1");
    assert_eq!(b.row_text(1), "r3");
    assert_eq!(b.row_text(3), "scrolled");
    assert_eq!(b.row_text(4), "r5");

    // Alt screen
    let mut alt_input = b"\x1b[?1049h".to_vec();
    alt_input.extend_from_slice(body.as_bytes());
    let (mut a, mut b) = round_trip(20, 6, 50, &alt_input);
    assert_eq!(b.mode_state.scroll_region, 1..4);
    a.feed(b"\naltscroll");
    b.feed(b"\naltscroll");
    assert_same_screen(&a, &b, "alt scroll region");
    assert_eq!(b.row_text(0), "r1");
    assert_eq!(b.row_text(3), "altscroll");
    assert_eq!(b.row_text(4), "r5");
}

#[test]
fn scroll_region_invalid_and_reset_semantics() {
    let mut t = Terminal::new(20, 6, 20);
    // Valid region 2..=5 (0-based 1..5).
    t.feed(b"\x1b[2;5r");
    assert_eq!(t.mode_state.scroll_region, 1..5);
    // Invalid (top >= bottom): ignored.
    t.feed(b"\x1b[4;3r");
    assert_eq!(t.mode_state.scroll_region, 1..5);
    t.feed(b"\x1b[4;4r");
    assert_eq!(t.mode_state.scroll_region, 1..5);
    // DECCOLM is ignored, as in xterm without `c132` (docs/conformance.md).
    t.feed(b"\x1b[?3h");
    assert_eq!(t.mode_state.scroll_region, 1..5);
    // Resize resets scrolling region.
    t.feed(b"\x1b[2;4r");
    assert_eq!(t.mode_state.scroll_region, 1..4);
    t.resize(25, 10);
    assert_eq!(t.mode_state.scroll_region, 0..10);
    // RIS resets scrolling region.
    t.feed(b"\x1b[3;8r");
    assert_eq!(t.mode_state.scroll_region, 2..8);
    t.feed(b"\x1bc");
    assert_eq!(t.mode_state.scroll_region, 0..10);
}

#[test]
fn origin_mode_with_scroll_region_round_trip() {
    let input = concat!(
        "r1\r\nr2\r\nr3\r\nr4\r\nr5\r\nr6",
        "\x1b[2;5r", // 0-based 1..5
        "\x1b[?6h",  // ORIGIN on -> homes to row 1 (1-based row 2)
        "\x1b[2;4H", // relative row 2, col 4 -> abs row 2 (0-based), col 3
    );
    let (mut a, mut b) = round_trip(20, 6, 50, input.as_bytes());
    assert!(b.mode().contains(TermMode::ORIGIN));
    assert_eq!(b.mode_state.scroll_region, 1..5);
    assert_eq!(a.cursor(), b.cursor());
    assert_eq!(b.cursor().row, Some(2));
    assert_eq!(b.cursor().col, 3);
    // Verify CUP is still relative to scroll region in `b`.
    a.feed(b"\x1b[1;1HZ");
    b.feed(b"\x1b[1;1HZ");
    assert_same_screen(&a, &b, "origin mode CUP");
    assert_eq!(b.row_cells(1)[0].c, 'Z');
}

#[test]
fn tab_stops_round_trip_and_resize() {
    let input = concat!(
        "\x1b[3g",       // clear all stops
        "\x1b[4G\x1bH",  // col 3
        "\x1b[12G\x1bH", // col 11
        "\x1b[19G\x1bH", // col 18
        "\x1b[1;1H",
        "a\tb\tc\td",
    );
    let (mut a, mut b) = round_trip(30, 6, 50, input.as_bytes());
    assert_eq!(a.mode_state.tabs, b.mode_state.tabs);
    assert_same_screen(&a, &b, "custom tabs content");
    // Feed another tab on row 1 to prove live tab stops match.
    a.feed(b"\r\n\tX");
    b.feed(b"\r\n\tX");
    assert_same_screen(&a, &b, "custom tabs live HT");
    assert_eq!(b.row_cells(1)[3].c, 'X');

    // Clear-all (no stops left).
    let (mut a, mut b) = round_trip(20, 4, 10, b"\x1b[3ghello");
    assert_eq!(a.mode_state.tabs, b.mode_state.tabs);
    a.feed(b"\r\n\tY");
    b.feed(b"\r\n\tY");
    assert_same_screen(&a, &b, "cleared tabs live HT");

    // Growing keeps the custom stops; TBC 3 cleared those of the new columns too, as in xterm.
    let mut r = Terminal::new(12, 4, 10);
    r.feed(b"\x1b[3g\x1b[5G\x1bH");
    r.resize(24, 4);
    assert!(r.mode_state.tabs[4]);
    assert!(!r.mode_state.tabs[8]);
    assert!(!r.mode_state.tabs[16]);
    let snap = r.snapshot();
    let mut r2 = Terminal::new(24, 4, 10);
    r2.feed(&snap);
    assert_eq!(r.mode_state.tabs, r2.mode_state.tabs);
    r.feed(b"\x1b[1;1H\tA\tB");
    r2.feed(b"\x1b[1;1H\tA\tB");
    assert_same_screen(&r, &r2, "resized custom tabs");
}

#[test]
fn charsets_g0_g1_and_active_round_trip() {
    // G0=DEC graphics active, content written with ASCII first.
    let input = b"abc\x1b(0q";
    let (mut a, mut b) = round_trip(20, 4, 10, input);
    assert_eq!(
        a.term().grid().cursor.charsets,
        b.term().grid().cursor.charsets
    );
    assert_eq!(b.mode_state.active_charset, CharsetIndex::G0);
    a.feed(b"qqx");
    b.feed(b"qqx");
    assert_same_screen(&a, &b, "G0 DEC active");
    assert_eq!(b.row_text(0), "abc───│");

    // G0=ASCII, G1=DEC graphics, SO (G1) active.
    let input = b"plain \x1b)0\x0elq";
    let (mut a, mut b) = round_trip(20, 4, 10, input);
    assert_eq!(b.mode_state.active_charset, CharsetIndex::G1);
    assert_eq!(
        b.term().grid().cursor.charsets[CharsetIndex::G1],
        StandardCharset::SpecialCharacterAndLineDrawing
    );
    a.feed(b"qk\x0fok");
    b.feed(b"qk\x0fok");
    assert_same_screen(&a, &b, "G1 DEC active via SO");
    assert_eq!(b.row_text(0), "plain ┌──┐ok");
}

#[test]
fn charsets_on_alt_screen_do_not_corrupt_alt_content() {
    let input = concat!(
        "primary",
        "\x1b(0qq", // primary has G0=DEC active
        "\x1b[?1049h",
        "\x1b[1;1H",
        "\x1b(Bqwe\x1b(0q", // alt writes ASCII "qwe" then switches to DEC and writes '─'
        "\x1b[2;1H",
    );
    let (mut a, mut b) = round_trip(20, 6, 20, input.as_bytes());
    assert_same_screen(&a, &b, "alt with primary DEC charset");
    assert_eq!(b.row_text(0), "qwe─");
    a.feed(b"q");
    b.feed(b"q");
    assert_same_screen(&a, &b, "alt subsequent q");
}

#[test]
fn gfx_hooks_primary_history_and_screen() {
    let mut a = Terminal::new(20, 4, 20);
    for i in 0..10 {
        a.feed(format!("line {i}\r\n").as_bytes());
    }
    let hist = a.history_size() as i32;
    assert!(hist >= 5);
    let requested = vec![-hist, -hist + 2, -1, 0, 2, 3];
    let seen: RefCell<Vec<(i32, bool)>> = RefCell::new(Vec::new());
    let at_line = |line: i32, alt: bool, out: &mut Vec<u8>| {
        seen.borrow_mut().push((line, alt));
        // Recognizable APC no-op plus CUF/CR leaving cursor at col 0.
        out.extend_from_slice(b"\x1b[2C\x1b_Gq=2\x1b\\\r");
    };
    let hooks = GfxHooks {
        prelude: b"\x1b_Gq=2;p\x1b\\",
        primary_lines: &requested,
        alt_lines: &[],
        at_line: &at_line,
        trailer: b"\x1b_Gq=2;t\x1b\\",
    };
    let snap = snapshot(
        &mut a.term,
        &a.title,
        a.extra.modify_other_keys,
        &a.mode_state,
        &hooks,
        &a.cold,
        usize::MAX,
    )
    .bytes;
    assert_eq!(
        *seen.borrow(),
        requested.iter().map(|&l| (l, false)).collect::<Vec<_>>()
    );
    let mut b = Terminal::new(20, 4, 20);
    b.feed(&snap);
    assert_same_screen(&a, &b, "gfx hooks primary round trip");
    assert_eq!(a.history_size(), b.history_size());
}

#[test]
fn gfx_hooks_verify_exact_cursor_line_in_rebuilder() {
    // Emit a unique printable marker into unused cells? No, prompt says at_line uses CUF, APC, CR.
    // To verify the rebuilding terminal's cursor IS at col 0 of the exact target line when
    // at_line runs, encode each requested line's index into an APC marker, split the snapshot on
    // each APC marker, and inspect the live rebuilding terminal's cursor row/col/history!
    let mut a = Terminal::new(12, 4, 20);
    // Mix normal lines and a soft-wrap chain longer than `rows` (4).
    a.feed(b"h0\r\nh1\r\n");
    // 6-row continuous wrap (72 'W' chars at width 12).
    a.feed(&b"W".repeat(70));
    a.feed(b"\r\nend");
    let hist = a.history_size() as i32;
    let total_lines = hist + a.rows() as i32;
    let requested: Vec<i32> = (-hist..a.rows() as i32).collect();
    let seen = RefCell::new(Vec::new());
    let at_line = |line: i32, alt: bool, out: &mut Vec<u8>| {
        seen.borrow_mut().push((line, alt));
        out.extend_from_slice(format!("\x1b_GL={line},{}\x1b\\", u8::from(alt)).as_bytes());
    };
    let hooks = GfxHooks {
        prelude: b"",
        primary_lines: &requested,
        alt_lines: &[],
        at_line: &at_line,
        trailer: b"",
    };
    let snap = snapshot(
        &mut a.term,
        &a.title,
        a.extra.modify_other_keys,
        &a.mode_state,
        &hooks,
        &a.cold,
        usize::MAX,
    )
    .bytes;
    assert_eq!(seen.borrow().len(), requested.len());

    // Step through snapshot byte chunks split right at each `\x1b_GL=` marker.
    let mut b = Terminal::new(12, 4, 20);
    let mut pos = 0;
    let marker = b"\x1b_GL=";
    let mut checked = 0;
    while let Some(rel) = snap[pos..].windows(marker.len()).position(|w| w == marker) {
        let start = pos + rel;
        b.feed(&snap[pos..start]);
        let end_rel = snap[start..]
            .windows(2)
            .position(|w| w == b"\x1b\\")
            .unwrap();
        let payload = std::str::from_utf8(&snap[start + marker.len()..start + end_rel]).unwrap();
        let (line_s, alt_s) = payload.split_once(',').unwrap();
        let line: i32 = line_s.parse().unwrap();
        assert_eq!(alt_s, "0");

        let g = b.term().grid();
        assert_eq!(
            g.cursor.point.column,
            Column(0),
            "line {line}: not at col 0"
        );
        assert!(
            !g.cursor.input_needs_wrap,
            "line {line}: pending wrap must be off"
        );
        assert!(
            b.mode_state.has_default_scroll_region(),
            "line {line}: scroll region must be default"
        );
        assert!(
            !b.mode().contains(TermMode::ORIGIN),
            "line {line}: origin mode must be off"
        );
        // Check that the line currently under the cursor matches the source line text!
        let cur_row = g.cursor.point.line.0;
        let expected_row = &a.term().grid()[Line(line)][..];
        let got_row = &g[Line(cur_row)][..];
        assert_eq!(
            expected_row.iter().map(|c| c.c).collect::<String>(),
            got_row.iter().map(|c| c.c).collect::<String>(),
            "line {line}: rebuilder cursor is on wrong row (total={total_lines})"
        );

        pos = start + end_rel + 2;
        checked += 1;
    }
    b.feed(&snap[pos..]);
    assert_eq!(checked, requested.len());
    assert_same_screen(&a, &b, "gfx hooks soft-wrap chain round trip");
}

#[test]
fn gfx_hooks_alt_screen_and_1_row_terminal() {
    // 1-row terminal with history
    let mut a = Terminal::new(10, 1, 10);
    a.feed(b"aa\r\nbb\r\ncc");
    let req = [-2, -1, 0];
    let seen = RefCell::new(Vec::new());
    let at_line = |line: i32, alt: bool, out: &mut Vec<u8>| {
        seen.borrow_mut().push((line, alt));
        out.extend_from_slice(b"\x1b_Gq=2\x1b\\");
    };
    let hooks = GfxHooks {
        prelude: b"",
        primary_lines: &req,
        alt_lines: &[],
        at_line: &at_line,
        trailer: b"",
    };
    let snap = snapshot(
        &mut a.term,
        &a.title,
        a.extra.modify_other_keys,
        &a.mode_state,
        &hooks,
        &a.cold,
        usize::MAX,
    )
    .bytes;
    assert_eq!(*seen.borrow(), vec![(-2, false), (-1, false), (0, false)]);
    let mut b = Terminal::new(10, 1, 10);
    b.feed(&snap);
    assert_same_screen(&a, &b, "1-row gfx hooks");

    // Alt screen with both primary_lines and alt_lines
    let mut a = Terminal::new(16, 4, 10);
    a.feed(b"p0\r\np1\r\np2\r\np3\r\np4\x1b[?1049h\x1b[2;1Halt1");
    let prim_req = [-1, 0, 3];
    let alt_req = [0, 1, 3];
    let seen = RefCell::new(Vec::new());
    let at_line = |line: i32, alt: bool, out: &mut Vec<u8>| {
        seen.borrow_mut().push((line, alt));
        out.extend_from_slice(b"\x1b_Gq=2\x1b\\");
    };
    let hooks = GfxHooks {
        prelude: b"",
        primary_lines: &prim_req,
        alt_lines: &alt_req,
        at_line: &at_line,
        trailer: b"",
    };
    let snap = snapshot(
        &mut a.term,
        &a.title,
        a.extra.modify_other_keys,
        &a.mode_state,
        &hooks,
        &a.cold,
        usize::MAX,
    )
    .bytes;
    assert_eq!(
        *seen.borrow(),
        vec![
            (-1, false),
            (0, false),
            (3, false),
            (0, true),
            (1, true),
            (3, true),
        ]
    );
    let mut b = Terminal::new(16, 4, 10);
    b.feed(&snap);
    assert_same_screen(&a, &b, "alt gfx hooks");
    assert_eq!(b.term().screen_lines(), 4);
}

#[test]
fn snapshot_direct_signature_works_with_none_hooks() {
    let mut a = Terminal::new(20, 4, 10);
    a.feed(b"direct snapshot");
    let snap = snapshot(
        &mut a.term,
        &a.title,
        a.extra.modify_other_keys,
        &a.mode_state,
        &GfxHooks::none(),
        &a.cold,
        usize::MAX,
    )
    .bytes;
    let mut b = Terminal::new(20, 4, 10);
    b.feed(&snap);
    assert_same_screen(&a, &b, "direct snapshot signature");
}

// ---- fidelity v3: the parked fuzz/known/snapshot classes ----

#[test]
fn pending_wrap_on_a_wrapped_row_keeps_the_wrap() {
    // RI moves the cursor up but keeps its pending wrap; the row it lands on soft-wraps.
    let (mut a, mut b) = round_trip(2, 9, 0, b"qtle\x1bM");
    assert!(a.term().grid().cursor.input_needs_wrap);
    assert_same_screen(&a, &b, "after RI");
    assert_eq!(b.text(true, None), "qtle");
    assert!(b.term().grid().cursor.input_needs_wrap);
    // The next character wraps from row 0 in both.
    a.feed(b"Z");
    b.feed(b"Z");
    assert_same_screen(&a, &b, "after Z");
    // Scrolled rows under a pending cursor (CSI T), several wrapped rows below it.
    for input in [
        &b"\x1b[2;1Htoateason=halfson\x1b[T"[..],
        b"abcdefgh\x1bM\x1bM",
        b"\x1b[3;5r\x1b[3;1Habcdefgh\x1bM",
    ] {
        let (a, b) = round_trip(4, 8, 3, input);
        assert_same_screen(&a, &b, &format!("{input:?}"));
        assert_eq!(
            a.term().grid().cursor.input_needs_wrap,
            b.term().grid().cursor.input_needs_wrap,
            "{input:?}"
        );
    }
}

#[test]
fn wide_char_pushed_into_the_last_column_survives() {
    // ICH pushes 한 into the last column and its spacer off the row. Since the xterm fixes
    // (docs/conformance.md) the split glyph is blanked, as in xterm, so the round trip only
    // has to agree on that.
    for (cols, input) in [
        (8u16, "-016 한\x1b[H\x1b[2@"),
        (6, "글 스\x1b[;H\x1b[2@"),
        (5, "a한한\x1b[H\x1b[@"),
        (12, "a\tb한\x1b[H\x1b[2@"),
    ] {
        let (a, b) = round_trip(cols, 3, 0, input.as_bytes());
        assert_same_screen(&a, &b, input);
        let last = a.row_cells(0)[usize::from(cols) - 1].clone();
        assert!(
            !last.flags.contains(Flags::WIDE_CHAR),
            "{input}: half a glyph left"
        );
    }
}

#[test]
fn pending_wrap_reached_from_the_row_above() {
    // Fuzz repro: the row below the pending cursor is the scroll region's top (RI there would
    // scroll), so the pending wrap is set on the row above and carried down with LF.
    let (a, b) = round_trip(2, 7, 3, b"[\xb92b6\x1b[3r\tf\x0c");
    assert!(a.term().grid().cursor.input_needs_wrap, "setup");
    assert_same_screen(&a, &b, "LF path");
    assert!(b.term().grid().cursor.input_needs_wrap);
}

#[test]
fn tab_mark_on_a_wrapped_last_cell_survives() {
    // Fuzz repro: a tab marks the last cell of a row that then soft-wraps.
    let (a, b) = round_trip(2, 2, 0, b"1u2\t\x1b[AZ\n3");
    assert_eq!(a.row_cells(0)[1].c, '\t', "setup");
    assert_same_screen(&a, &b, "tab + wrap");
    // The ESC 7 used to rebuild it does not leave a stray saved cursor.
    assert_eq!(
        a.term().grid().saved_cursor.point,
        b.term().grid().saved_cursor.point
    );
}

#[test]
fn narrow_cluster_written_without_autowrap_stays_narrow() {
    // Fuzz repro: DECAWM off, a flag cluster in the last column stays one narrow cell.
    let (a, b) = round_trip(
        10,
        7,
        3,
        "\x1b[?7lXXX9@ ab \u{1F1F0}\u{1F1F7}\nM".as_bytes(),
    );
    assert_same_screen(&a, &b, "nowrap cluster");
    assert!(!b.term().mode().contains(TermMode::LINE_WRAP));
}

#[test]
fn unpaired_regional_indicators_side_by_side_do_not_join() {
    // DECAWM off: the second indicator overwrites the last column instead of pairing.
    let input = "\x1b[?7labcdefgh\u{1F1F0}x\u{1F1F0}".as_bytes();
    let (a, b) = round_trip(10, 3, 0, input);
    let r = a.row_cells(0);
    assert_eq!((r[8].c, r[9].c), ('\u{1F1F0}', '\u{1F1F0}'), "setup");
    assert_same_screen(&a, &b, "RI pair");
}

#[test]
fn tab_over_a_wide_spacer_at_a_wrapped_row_end() {
    // Fuzz repro: the tab mark sits in the spacer of a wide char that starts a wrapped row.
    let (a, b) = round_trip(2, 2, 3, b"ilt[()c \xec\x8a\xa4?\x1b[H\t\t");
    assert_same_screen(&a, &b, "tab over spacer");
    assert_eq!(a.text(true, None), b.text(true, None));
}

#[test]
fn unpaired_regional_indicators_at_a_wrapped_row_end() {
    // The pair ends a row that then soft-wraps (autowrap back on before the wrap).
    let input = "\x1b[?7labcdefgh\u{1F1F0}x\u{1F1F0}\x1b[?7hZ".as_bytes();
    let (a, b) = round_trip(10, 3, 0, input);
    assert!(wraps(&a.term().grid()[Line(0)][..]), "setup");
    assert_same_screen(&a, &b, "RI pair + wrap");
}

/// A flag or a keycap written into the last column (or at the right margin) with autowrap off
/// keeps one column. Moved into the row by DCH it was written as a wide one, over its neighbour.
#[test]
fn a_cluster_without_room_keeps_its_neighbours() {
    for input in [
        "\x1b[?7l01234567 🇰🇷\x1b[3G\x1b[4P\x1b[7Gcde",
        "\x1b[?69h\x1b[1;4s\x1b[?7labc🇰🇷\x1b[?69l\x1b[1;5Hdefghi",
        "\x1b[?7l\x1b[44m012345678❤\u{FE0F}\x1b[0m\x1b[1G\x1b[9P\x1b[2Gbc",
        // Side by side, where one would join the next.
        "\x1b[?7l\x1b[10G🇷\x1b9\x1b[10G🇰🇷\x1b9\x1b[10G🇰\x1b9\x1b[1Ga",
        "0123456789a\x1b[?7l\x1b[2;10H🇰🇷\x1b[2;1H\x1b[9P\x1b[2;2Hbc",
    ] {
        let (a, b) = round_trip(10, 3, 5, input.as_bytes());
        assert_same_screen(&a, &b, input);
        assert_eq!(a.text(true, None), b.text(true, None), "{input:?}");
    }
}

/// A cursor saved with DECOM on and a wrap pending: the char that brings the wrap back was
/// printed after DECOM was reset, which homes the cursor.
#[test]
fn saved_pending_wrap_in_origin_mode() {
    let (a, b) = round_trip(3, 3, 3, b"\x1b[?6h \"F[3D\x1b7S\t\t");
    assert_same_screen(&a, &b, "saved with DECOM");
    assert_eq!(
        a.term().grid().saved_cursor.point,
        b.term().grid().saved_cursor.point
    );
}
