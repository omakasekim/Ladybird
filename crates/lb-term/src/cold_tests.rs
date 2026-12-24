//! Compressed scrollback (cold.rs, compact.rs): a terminal that compresses is the same, for
//! every reader, as one that does not.

use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Cell;

use crate::cold::{BLOCK_ROWS, KEEP_ROWS, SPARE_ROWS};
use crate::search::Search;
use crate::{SelectionKind, Terminal};

/// Deterministic mixed output: plain, coloured, wide chars, long soft-wrapped lines, links,
/// tabs, clusters.
pub(crate) fn corpus(from: usize, lines: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for i in from..from + lines {
        let line = match i % 9 {
            0 => format!("plain line {i:06} the quick brown fox\r\n"),
            1 => format!("\x1b[1;31merror\x1b[0m: line {i:06} \x1b[38;5;208mwarn\x1b[0m\r\n"),
            2 => format!("wide 日本語 {i:06} ✓ e\u{301}\r\n"),
            3 => format!("long {i:06} {}\r\n", "wrap (me ".repeat(25)),
            4 => {
                format!("\x1b]8;id=x{i};https://example.com/{i}\x1b\\link {i:06}\x1b]8;;\x1b\\\r\n")
            }
            5 => format!("\x1b[48;2;10;20;30mbg {i:06}\x1b[K\x1b[0m\r\n"),
            6 => format!("\x1b[4:3m\x1b[58;5;9mcurly {i:06}\x1b[0m tail   \r\n"),
            7 => format!("\ttab {i:06}\there\t|\r\n"),
            _ => format!("{}한\u{1F468}\u{200D}\u{1F469} {i:06}\r\n", "x".repeat(79)),
        };
        out.extend_from_slice(line.as_bytes());
    }
    out
}

/// (compressed, plain) after the same output.
fn pair(sb: usize, lines: usize) -> (Terminal, Terminal) {
    let mut a = Terminal::new(80, 24, sb);
    let mut b = Terminal::new(80, 24, sb);
    b.set_compression(false);
    for chunk in corpus(0, lines).chunks(7919) {
        a.feed(chunk);
        b.feed(chunk);
    }
    a.compact();
    b.compact();
    assert!(a.frozen_rows() >= sb - KEEP_ROWS - BLOCK_ROWS);
    assert_eq!(b.frozen_rows(), 0);
    (a, b)
}

#[track_caller]
fn same(a: &mut Terminal, b: &mut Terminal) {
    if let Some(d) = a.difference(b, true) {
        panic!("{d}");
    }
}

fn same_viewport(a: &Terminal, b: &Terminal) {
    assert_eq!(a.display_offset(), b.display_offset());
    for r in 0..usize::from(a.rows()) {
        assert_eq!(a.viewport_to_abs(r), b.viewport_to_abs(r), "row {r}");
        assert_eq!(a.row_text(r), b.row_text(r), "row {r}");
        assert!(a.row_cells(r) == b.row_cells(r), "row {r} cells");
    }
}

#[test]
fn frozen_rows_are_small_and_equal() {
    let (mut a, mut b) = pair(10_000, 12_000);
    assert_eq!(a.history_size(), 10_000);
    assert!(a.frozen_bytes() < 1 << 20, "{} bytes", a.frozen_bytes());
    same(&mut a, &mut b);
    assert_eq!(a.text(true, None), b.text(true, None));
    assert_eq!(a.text(true, Some(500)), b.text(true, Some(500)));
    let (first, end) = (a.first_abs_line(), a.top_abs() + 23);
    let hot = a.hot_first_line();
    assert!(hot > first + 9000);
    for (s, e) in [
        (first, end),
        (hot - 40, hot + 40),
        (hot - 1, hot),
        (hot - 300, hot - 200),
        (first - 5, first + 2),
        (i64::MIN, i64::MAX),
    ] {
        assert_eq!(a.text_abs(s, e), b.text_abs(s, e), "range {s}..={e}");
    }
    assert!(a.snapshot() == b.snapshot());
}

#[test]
fn for_each_line_is_the_same() {
    let (a, b) = pair(3_000, 4_000);
    let (first, end) = (a.first_abs_line(), a.top_abs() + 23);
    let collect = |t: &Terminal, step: i64| {
        let mut v = Vec::new();
        let mut at = first;
        while at <= end {
            at = t.for_each_line_abs(at, (at + step).min(end), |l, s| v.push((l, s.to_owned())));
            v.push((at, "next".to_owned()));
        }
        v
    };
    for step in [0, 7, 333, 5000] {
        assert_eq!(collect(&a, step), collect(&b, step), "step {step}");
    }
    let row = |t: &Terminal, l: i64| t.line_cells(l).map(|c| c.to_vec());
    for l in [
        first - 1,
        first,
        a.hot_first_line() - 1,
        a.hot_first_line(),
        end,
        end + 1,
    ] {
        assert!(row(&a, l) == row(&b, l), "line {l}");
    }
    assert!(b.cold_lines(first, first + 3).is_empty());
    let rows = a.cold_lines(first, first + 3);
    assert_eq!(rows.len(), 3);
    assert!(Some(&rows[1]) == row(&b, first + 1).as_ref());
}

#[test]
fn scrolling_back_thaws_only_what_it_needs() {
    let (mut a, mut b) = pair(10_000, 12_000);
    let frozen = a.frozen_rows();
    for t in [&mut a, &mut b] {
        t.scroll(600);
    }
    same_viewport(&a, &b);
    assert!(a.frozen_rows() < frozen && a.frozen_rows() > frozen - 2000);
    // Scrolled back, rows stay as they are.
    assert!(!a.wants_compaction());
    for t in [&mut a, &mut b] {
        t.feed(&corpus(12_000, 40));
    }
    same_viewport(&a, &b);
    same(&mut a, &mut b);
    for t in [&mut a, &mut b] {
        t.scroll_to_top();
    }
    assert_eq!(a.display_offset(), 10_000);
    assert_eq!(a.frozen_rows(), 0);
    same_viewport(&a, &b);
    for t in [&mut a, &mut b] {
        t.scroll_to_bottom();
    }
    a.compact();
    assert!(a.frozen_rows() > 9_000);
    same(&mut a, &mut b);
}

#[test]
fn output_after_compaction_keeps_the_limit() {
    let (mut a, mut b) = pair(2_000, 2_500);
    let mut from = 2_500;
    for n in [1usize, 30, 400, 5, 1900, 3000] {
        let data = corpus(from, n);
        from += n;
        a.feed(&data);
        b.feed(&data);
        assert_eq!(a.history_size(), 2_000);
        same(&mut a, &mut b);
        a.compact();
        same(&mut a, &mut b);
    }
}

#[test]
fn slices_end_and_give_memory_back() {
    let mut a = Terminal::new(80, 24, 10_000);
    a.feed(&corpus(0, 5_000));
    let mut steps = 0;
    while a.compact_step(256) {
        steps += 1;
    }
    assert!(steps >= 15, "{steps}");
    assert!(!a.wants_compaction() && !a.compact_step(256));
    // A little output does not make it start over.
    a.feed(&corpus(5_000, SPARE_ROWS / 8));
    assert!(!a.wants_compaction());
    a.feed(&corpus(5_100, KEEP_ROWS + BLOCK_ROWS));
    assert!(a.wants_compaction());
}

#[test]
fn search_is_the_same() {
    let (a, b) = pair(10_000, 12_000);
    for (pattern, step) in [
        (r"line 0\d\d\d\d[05] ", 2000),
        (r"\(me\s+wrap", 100),
        ("한", 1),
        (r"x{79}", 700),
        ("no such text", 5000),
    ] {
        let run = |t: &Terminal| {
            let mut s = Search::new(pattern, None).unwrap();
            let mut n = 0;
            while !s.step(t, step) {
                n += 1;
            }
            let m: Vec<_> = s.matches().iter().map(|m| (m.start, m.end)).collect();
            (n, m)
        };
        let (x, y) = (run(&a), run(&b));
        assert_eq!(x, y, "{pattern}");
        assert_eq!(x.1.is_empty(), pattern.starts_with("no"), "{pattern}");
    }
}

#[test]
fn selections_reach_into_frozen_rows() {
    let (mut a, mut b) = pair(3_000, 4_000);
    let (first, hot) = (a.first_abs_line(), a.hot_first_line());
    for t in [&mut a, &mut b] {
        t.select_abs_lines(hot - 20, hot + 5);
    }
    assert_eq!(a.selection_text(), b.selection_text());
    // A pinned selection keeps the rows from being frozen again.
    assert!(!a.wants_compaction());
    for t in [&mut a, &mut b] {
        t.selection_clear();
        t.select_all();
    }
    assert_eq!(a.selection_text(), b.selection_text());
    assert_eq!(a.frozen_rows(), 0);
    a.selection_clear();
    b.selection_clear();
    a.compact();
    // Word and line selections grow over soft wraps and to a bracket's partner.
    for kind in [SelectionKind::Semantic, SelectionKind::Lines] {
        for abs in first..first + 30 {
            for t in [&mut a, &mut b] {
                t.scroll_to_abs_line(abs);
                t.selection_start(kind, 2, 12, false);
                t.selection_update(5, 40, true);
            }
            assert_eq!(a.selection_text(), b.selection_text(), "{kind:?} at {abs}");
            for t in [&mut a, &mut b] {
                t.selection_clear();
                t.scroll_to_bottom();
            }
            a.compact();
        }
    }
    same(&mut a, &mut b);
}

#[test]
fn ensure_line_gives_grid_rows() {
    let (mut a, mut b) = pair(3_000, 4_000);
    let abs = a.first_abs_line() + 1500;
    let read = |t: &Terminal| -> Option<Vec<Cell>> {
        let l = t.abs_to_grid_line(abs)?;
        Some(t.term().grid()[Line(l)][..].to_vec())
    };
    assert!(read(&a).is_none());
    a.ensure_line(abs);
    b.ensure_line(abs);
    assert!(read(&a).is_some() && read(&a) == read(&b));
    same(&mut a, &mut b);
}

#[test]
fn resizes_reflow_everything() {
    let (mut a, mut b) = pair(3_000, 4_000);
    for (cols, rows) in [(80, 40), (80, 10), (120, 30), (33, 24), (2, 2), (80, 24)] {
        for t in [&mut a, &mut b] {
            t.resize(cols, rows);
        }
        same(&mut a, &mut b);
        a.compact();
        b.compact();
        same(&mut a, &mut b);
    }
}

#[test]
fn resizes_count_lines_on_the_alternate_screen_too() {
    let (mut a, mut b) = pair(1_000, 1_500);
    for t in [&mut a, &mut b] {
        t.feed(b"\x1b[?1049hfull screen");
    }
    a.compact();
    same(&mut a, &mut b);
    for (cols, rows) in [(80, 5), (80, 50), (40, 20), (100, 24)] {
        for t in [&mut a, &mut b] {
            t.resize(cols, rows);
        }
        same(&mut a, &mut b);
        a.compact();
        b.compact();
        same(&mut a, &mut b);
    }
    for t in [&mut a, &mut b] {
        t.feed(b"\x1b[?1049l$ ");
        t.feed(&corpus(1_500, 20));
    }
    same(&mut a, &mut b);
}

#[test]
fn clearing_drops_frozen_rows() {
    for clear in [&b"\x1b[3J"[..], b"\x1bc", b"\x1b[3Jmore\r\nlines\r\n"] {
        let (mut a, mut b) = pair(1_000, 1_500);
        for t in [&mut a, &mut b] {
            t.feed(clear);
        }
        assert_eq!(a.frozen_rows(), 0);
        same(&mut a, &mut b);
    }
    let (mut a, mut b) = pair(1_000, 1_500);
    for t in [&mut a, &mut b] {
        t.clear_history();
    }
    assert_eq!((a.frozen_rows(), a.history_size()), (0, 0));
    same(&mut a, &mut b);
}

#[test]
fn images_on_frozen_lines_stay() {
    let mut a = Terminal::new(80, 24, 2_000);
    let mut b = Terminal::new(80, 24, 2_000);
    b.set_compression(false);
    // 2x2 RGB pixels.
    let image = b"\x1b_Ga=T,f=24,s=2,v=2,c=4,r=2,q=2;AAAAAAAAAAAAAAAA\x1b\\\r\n\r\n";
    for t in [&mut a, &mut b] {
        t.feed(&corpus(0, 100));
        t.feed(image);
        t.feed(&corpus(100, 900));
    }
    a.compact();
    assert_eq!(a.graphics().placements().len(), 1);
    same(&mut a, &mut b);
    assert!(a.snapshot() == b.snapshot());
    let line = a.graphics().placements()[0].line;
    assert!(line < a.hot_first_line());
    for t in [&mut a, &mut b] {
        t.scroll_to_abs_line(line);
        assert_eq!(t.visible_images().len(), 1);
    }
    for t in [&mut a, &mut b] {
        t.scroll_to_bottom();
        t.feed(&corpus(1000, 1100));
    }
    assert!(a.graphics().placements().is_empty());
    same(&mut a, &mut b);
}

#[test]
fn the_limit_can_change() {
    let (mut a, mut b) = pair(3_000, 4_000);
    for limit in [2_500, 100, 5_000, 0, 700] {
        for t in [&mut a, &mut b] {
            t.set_scrollback(limit);
        }
        same(&mut a, &mut b);
        for t in [&mut a, &mut b] {
            t.feed(&corpus(4_000, 900));
        }
        assert_eq!(a.history_size(), limit.min(a.history_size()));
        same(&mut a, &mut b);
        a.compact();
        same(&mut a, &mut b);
    }
}

#[test]
fn turning_it_off_restores_plain_rows() {
    let (mut a, mut b) = pair(3_000, 4_000);
    a.set_compression(false);
    assert_eq!((a.frozen_rows(), a.frozen_bytes()), (0, 0));
    assert!(!a.compact_step(256));
    same(&mut a, &mut b);
}

/// Spare rows alacritty keeps after a resize or a cleared history are given back.
#[test]
fn trimming_changes_nothing_visible() {
    let mut a = Terminal::new(80, 24, 1_000);
    let mut b = Terminal::new(80, 24, 1_000);
    a.feed(b"\x1b[?1049h\x1b[5;5H\x1b7alt\x1b[?1049l");
    b.feed(b"\x1b[?1049h\x1b[5;5H\x1b7alt\x1b[?1049l");
    for t in [&mut a, &mut b] {
        t.feed(b"one\r\ntwo\x1b7\r\nthree");
        t.resize(80, 50);
    }
    assert!(a.wants_compaction());
    a.compact();
    assert!(!a.wants_compaction());
    same(&mut a, &mut b);
    for t in [&mut a, &mut b] {
        t.feed(&corpus(0, 60));
    }
    a.compact();
    same(&mut a, &mut b);
    assert_eq!(
        a.term().grid()[Point::new(Line(0), Column(0))].c,
        b.row_cells(0)[0].c
    );
}

#[test]
fn folds_over_frozen_rows() {
    let (mut a, mut b) = pair(3_000, 4_000);
    let last = a.top_abs() + 23;
    for (from, to) in [(last - 30, last - 5), (last - 900, last - 5), (0, last - 2)] {
        for row in 0..24 {
            let mut texts = Vec::new();
            for t in [&mut a, &mut b] {
                t.set_folds(&[(from, to)]);
                // A click on any row, the fold itself too, then a drag to the bottom.
                t.selection_start(SelectionKind::Simple, row, 0, false);
                t.selection_update(23, 40, true);
                texts.push(t.selection_text());
            }
            assert_eq!(texts[0], texts[1], "{from}-{to} at {row}");
            // Rows further down can be empty.
            assert!(texts[0].is_some() || row > 0, "{from}-{to}");
            for t in [&mut a, &mut b] {
                t.selection_clear();
                t.set_folds(&[]);
            }
            a.compact();
        }
    }
    same(&mut a, &mut b);
}
