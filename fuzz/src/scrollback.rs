//! Compressed scrollback against plain scrollback (lb-term `cold.rs`, `compact.rs`).

use crate::Bytes;
use lb_term::{SelectionKind, Terminal};

fn fail(what: &str, op: usize) -> ! {
    panic!("operation {op}: {what} differs")
}

/// What a viewport shows must be the same.
fn same_view(a: &Terminal, b: &Terminal, op: usize) {
    if (a.display_offset(), a.history_size()) != (b.display_offset(), b.history_size()) {
        fail("scroll position", op);
    }
    if (a.first_abs_line(), a.viewport_to_abs(0)) != (b.first_abs_line(), b.viewport_to_abs(0)) {
        fail("line numbering", op);
    }
    if a.view_rows() != b.view_rows() {
        fail("folded view", op);
    }
    for row in 0..usize::from(a.rows()) {
        if !lb_term::same_cells(a.row_cells(row), b.row_cells(row)) {
            fail(&format!("row {row}"), op);
        }
    }
    if a.cursor() != b.cursor() {
        fail("cursor", op);
    }
    if a.selection_text() != b.selection_text() {
        fail("selection", op);
    }
}

/// Two terminals get the same operations: output (repeated, so that a small input fills the
/// scrollback), resizes, scrolling, selections, folds, searches, images, clearing, changes of
/// the limit. One compresses whenever the input says so, the other never does. After every
/// operation they must look the same, and be the same in the end.
pub fn cold(data: &[u8]) {
    let mut r = Bytes::new(data);
    let cols = u16::from(1 + r.u8() % 60);
    let rows = u16::from(1 + r.u8() % 14);
    let limit = [900usize, 400, 1500, 0, 650][usize::from(r.u8() % 5)];
    let mut a = Terminal::new(cols, rows, limit);
    let mut b = Terminal::new(cols, rows, limit);
    b.set_compression(false);
    let mut chunk: &[u8] = b"line\r\n";
    for op in 0..48 {
        if r.is_empty() {
            break;
        }
        let kind = r.u8();
        // Compress in pieces between operations, as an idle server does.
        match r.u8() % 4 {
            0 => a.compact(),
            1 => {
                a.compact_step(256);
            }
            _ => {}
        }
        b.compact();
        match kind % 20 {
            0..=5 => {
                let n = usize::from(r.u8());
                if n > 0 {
                    chunk = r.take(n);
                }
                // Enough to fill the scrollback with lines a few bytes long.
                let times = 1 + usize::from(r.u8()) * 6;
                let mut out = Vec::with_capacity((chunk.len() + 10) * times);
                for i in 0..times {
                    out.extend_from_slice(chunk);
                    if kind.is_multiple_of(2) {
                        out.extend_from_slice(format!("{i}\r\n").as_bytes());
                    }
                    if out.len() > 64 << 10 {
                        break;
                    }
                }
                for part in out.chunks(1 + usize::from(r.u16() % 8192)) {
                    a.feed(part);
                    b.feed(part);
                }
            }
            6 | 7 => {
                let (c, w) = (u16::from(1 + r.u8() % 70), u16::from(1 + r.u8() % 20));
                a.resize(c, w);
                b.resize(c, w);
            }
            8 => {
                let by = i32::from(r.u16() as i16 % 700);
                a.scroll(by);
                b.scroll(by);
            }
            9 => {
                a.scroll_to_top();
                b.scroll_to_top();
            }
            10 => {
                a.scroll_to_bottom();
                b.scroll_to_bottom();
            }
            11 => {
                let line = b.first_abs_line() + i64::from(r.u16() % 2000) - 5;
                a.scroll_to_abs_line(line);
                b.scroll_to_abs_line(line);
            }
            12 | 13 => {
                let kind = [
                    SelectionKind::Simple,
                    SelectionKind::Semantic,
                    SelectionKind::Lines,
                    SelectionKind::Block,
                ][usize::from(r.u8() % 4)];
                let (r0, c0, r1, c1) = (r.u8(), r.u8(), r.u8(), r.u8());
                for t in [&mut a, &mut b] {
                    let at = |r: u8, c: u8| {
                        (
                            usize::from(r) % usize::from(t.rows()),
                            usize::from(c) % usize::from(t.cols()),
                        )
                    };
                    let ((r0, c0), (r1, c1)) = (at(r0, c0), at(r1, c1));
                    t.selection_start(kind, r0, c0, false);
                    t.selection_update(r1, c1, true);
                }
            }
            14 => {
                let from = b.first_abs_line() + i64::from(r.u16() % 1600);
                let to = from + i64::from(r.u8());
                match r.u8() % 4 {
                    0 => {
                        a.select_all();
                        b.select_all();
                    }
                    1 => {
                        a.select_abs_lines(from, to);
                        b.select_abs_lines(from, to);
                    }
                    2 => {
                        a.ensure_line(from);
                        b.ensure_line(from);
                    }
                    _ => {
                        a.selection_clear();
                        b.selection_clear();
                    }
                }
            }
            15 => {
                let first = b.first_abs_line();
                let folds: Vec<(i64, i64)> = (0..r.u8() % 4)
                    .map(|_| {
                        let s = first + i64::from(r.u16() % 1600);
                        (s, s + i64::from(r.u16() % 700))
                    })
                    .collect();
                a.set_folds(&folds);
                b.set_folds(&folds);
            }
            16 => {
                let pattern = ["[0-9]5", "l.*e", r"\S+", "e\\s+l"][usize::from(r.u8() % 4)];
                let step = 1 + usize::from(r.u16() % 900);
                let run = |t: &Terminal| {
                    let Ok(mut s) = lb_term::search::Search::new(pattern, None) else {
                        return Vec::new();
                    };
                    while !s.step(t, step) {}
                    s.matches().iter().map(|m| (m.start, m.end)).collect()
                };
                if run(&a) != run(&b) {
                    fail("search", op);
                }
            }
            17 => {
                let from = b.first_abs_line() + i64::from(r.u16() % 1600) - 3;
                let to = from + i64::from(r.u16() % 900);
                if a.text_abs(from, to) != b.text_abs(from, to) {
                    fail("text of lines", op);
                }
                let lines = |t: &Terminal| {
                    let mut v = Vec::new();
                    let next = t.for_each_line_abs(from, to, |l, s| v.push((l, s.to_owned())));
                    (next, v)
                };
                if lines(&a) != lines(&b) {
                    fail("lines", op);
                }
                match (a.line_cells(from), b.line_cells(from)) {
                    (Some(x), Some(y)) if lb_term::same_cells(&x, &y) => {}
                    (None, None) => {}
                    _ => fail("cells of a line", op),
                }
            }
            18 => match r.u8() % 4 {
                0 => {
                    a.clear_history();
                    b.clear_history();
                }
                1 => {
                    let limit = usize::from(r.u16() % 1800);
                    a.set_scrollback(limit);
                    b.set_scrollback(limit);
                }
                2 => {
                    a.set_compression(false);
                    a.set_compression(true);
                }
                _ => {
                    a.reset();
                    b.reset();
                }
            },
            _ => {
                // Links without an id are numbered across terminals: compare what comes back.
                let (x, y) = (a.snapshot(), b.snapshot());
                if x != y {
                    let back = |s: &[u8]| {
                        let mut t = Terminal::new(a.cols(), a.rows(), a.scrollback_limit());
                        t.feed_snapshot(s);
                        t
                    };
                    if let Some(d) = back(&x).difference(&mut back(&y), false) {
                        panic!("operation {op}: snapshots differ: {d}");
                    }
                }
            }
        }
        same_view(&a, &b, op);
    }
    if a.text(true, None) != b.text(true, None) {
        fail("text", usize::MAX);
    }
    if let Some(d) = a.difference(&mut b, true) {
        panic!("in the end: {d}");
    }
}
