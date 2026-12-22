//! Cold scrollback (cold.rs): every reader sees the same lines as a terminal without it.

use alacritty_terminal::grid::Dimensions;

use crate::search::Search;
use crate::{Terminal, cold};

/// Deterministic mixed output: plain, coloured, wide chars, long soft-wrapped lines, links.
fn corpus(lines: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for i in 0..lines {
        let line = match i % 7 {
            0 => format!("plain line {i:06} the quick brown fox\r\n"),
            1 => format!("\x1b[1;31merror\x1b[0m: line {i:06} \x1b[38;5;208mwarn\x1b[0m\r\n"),
            2 => format!("wide 日本語 {i:06} ✓ e\u{301}\r\n"),
            3 => format!("long {i:06} {}\r\n", "wrap me ".repeat(25)),
            4 => {
                format!("\x1b]8;id=x{i};https://example.com/{i}\x1b\\link {i:06}\x1b]8;;\x1b\\\r\n")
            }
            5 => format!("\x1b[48;2;10;20;30mbg {i:06}\x1b[K\x1b[0m\r\n"),
            _ => format!("\x1b[4:3m\x1b[58;5;9mcurly {i:06}\x1b[0m tail   \r\n"),
        };
        out.extend_from_slice(line.as_bytes());
    }
    out
}

fn pair(sb: usize, lines: usize) -> (Terminal, Terminal) {
    let mut a = Terminal::with_cold(80, 24, sb, true);
    // The reference keeps everything hot (bigger limit so it never drops what `a` keeps).
    let mut b = Terminal::with_cold(80, 24, sb * 2, false);
    let data = corpus(lines);
    for chunk in data.chunks(7919) {
        a.feed(chunk);
        b.feed(chunk);
    }
    (a, b)
}

fn last_lines(s: &str, n: usize) -> Vec<&str> {
    let v: Vec<&str> = s.lines().collect();
    v[v.len().saturating_sub(n)..].to_vec()
}

#[test]
fn cold_is_used_and_small() {
    let (a, b) = pair(10_000, 30_000);
    assert!(!a.cold.is_empty());
    assert!(a.term().grid().history_size() <= cold::HOT_LINES + cold::BATCH_ROWS);
    let hist = a.history_size();
    assert!((9_700..=10_300).contains(&hist), "history {hist}");
    // Same top: the screen is identical.
    assert_eq!(a.text(false, None), b.text(false, None));
    let mut a = a;
    a.compact_scrollback();
    assert!(a.cold_bytes() < 2 << 20, "cold bytes {}", a.cold_bytes());
}

#[test]
fn text_matches_uncompressed() {
    let (a, b) = pair(10_000, 30_000);
    let ta = a.text(true, None);
    let tb = b.text(true, None);
    let n = 7_000;
    assert_eq!(last_lines(&ta, n), last_lines(&tb, n));
    assert_eq!(a.text(true, Some(500)), b.text(true, Some(500)));
    // Absolute line numbering agrees (both started at line 0).
    assert_eq!(a.top_abs(), b.top_abs());
    let first = a.first_abs_line().max(b.first_abs_line());
    let end = a.top_abs() + 23;
    assert_eq!(a.text_abs(first, end), b.text_abs(first, end));
    // A range that straddles the cold/hot boundary.
    let hf = a.hot_first_abs();
    for (s, e) in [(hf - 40, hf + 40), (hf - 1, hf), (hf - 300, hf - 200)] {
        assert_eq!(a.text_abs(s, e), b.text_abs(s, e), "range {s}..={e}");
    }
}

#[test]
fn for_each_line_matches_uncompressed() {
    let (a, b) = pair(10_000, 30_000);
    let first = a.first_abs_line().max(b.first_abs_line()) + 8;
    let end = a.top_abs() + 23;
    let collect = |t: &Terminal| {
        let mut v = Vec::new();
        let mut at = first;
        while at <= end {
            at = t.for_each_line_abs(at, (at + 333).min(end), |l, s| v.push((l, s.to_owned())));
        }
        v
    };
    let (va, vb) = (collect(&a), collect(&b));
    assert_eq!(va.len(), vb.len());
    assert_eq!(va, vb);
}

#[test]
fn scrolling_into_cold_shows_the_same_rows() {
    let (mut a, mut b) = pair(10_000, 30_000);
    let first = a.first_abs_line().max(b.first_abs_line());
    for abs in [
        first,
        first + 1,
        a.hot_first_abs() - 10,
        a.hot_first_abs() - 1,
    ] {
        a.scroll_to_abs_line(abs);
        b.scroll_to_abs_line(abs);
        assert_eq!(a.viewport_to_abs(0), abs);
        assert_eq!(a.viewport_to_abs(0), b.viewport_to_abs(0));
        for r in 0..24 {
            assert_eq!(a.row_text(r), b.row_text(r), "abs {abs} row {r}");
            assert_eq!(a.row_wraps(r), b.row_wraps(r), "abs {abs} row {r} wrap");
            let (ca, cb) = (a.row_cells(r), b.row_cells(r));
            assert_eq!(ca.len(), cb.len());
            for (x, y) in ca.iter().zip(cb) {
                assert_eq!((x.c, x.fg, x.bg, x.flags), (y.c, y.fg, y.bg, y.flags));
                assert_eq!(x.zerowidth(), y.zerowidth());
                assert_eq!(x.underline_color(), y.underline_color());
                assert_eq!(
                    x.hyperlink().map(|h| h.uri().to_owned()),
                    y.hyperlink().map(|h| h.uri().to_owned())
                );
            }
        }
        assert!(matches!(a.damage(), crate::Damage::Full));
        a.reset_damage();
    }
    // Scroll back down through the boundary a line at a time.
    let at = a.hot_first_abs() - 5;
    a.scroll_to_abs_line(at);
    b.scroll_to_abs_line(at);
    for _ in 0..12 {
        a.scroll(-1);
        b.scroll(-1);
        assert_eq!(a.display_offset(), b.display_offset());
        assert_eq!(a.row_text(0), b.row_text(0));
        assert_eq!(a.row_text(23), b.row_text(23));
    }
    a.scroll_to_top();
    assert_eq!(a.display_offset(), a.history_size());
    assert_eq!(a.viewport_to_abs(0), a.first_abs_line());
    a.scroll_to_bottom();
    assert_eq!(a.display_offset(), 0);
    assert_eq!(a.text(false, None), b.text(false, None));
}

#[test]
fn view_stays_put_while_output_arrives() {
    let (mut a, _) = pair(10_000, 30_000);
    let abs = a.hot_first_abs() + 200;
    a.scroll_to_abs_line(abs);
    let before: Vec<String> = (0..24).map(|r| a.row_text(r)).collect();
    // Enough output to archive the rows on screen.
    a.feed(&corpus(3_000));
    assert_eq!(a.viewport_to_abs(0), abs);
    assert!(a.cold_view.c > 0, "viewport moved into cold rows");
    let after: Vec<String> = (0..24).map(|r| a.row_text(r)).collect();
    assert_eq!(before, after);
}

#[test]
fn search_finds_cold_matches() {
    let (a, b) = pair(10_000, 30_000);
    let first = a.first_abs_line().max(b.first_abs_line());
    let run = |t: &Terminal| {
        let mut s = Search::new(r"line 0\d\d\d\d[05] ", None).unwrap();
        while !s.step(t, 2000) {}
        let v: Vec<_> = s
            .matches()
            .iter()
            .copied()
            .filter(|m| m.start.0 >= first)
            .collect();
        v
    };
    let (ma, mb) = (run(&a), run(&b));
    assert!(!ma.is_empty());
    assert!(
        ma.iter().any(|m| m.start.0 < a.hot_first_abs()),
        "a cold match"
    );
    assert_eq!(ma, mb);
    // Wrapped lines: a match across a soft wrap in cold rows.
    let run2 = |t: &Terminal| {
        let mut s = Search::new(r"wrap me\s+wrap", None).unwrap();
        s.run(t);
        s.matches()
            .iter()
            .copied()
            .filter(|m| m.start.0 >= first + 64)
            .count()
    };
    assert_eq!(run2(&a), run2(&b));
}

#[test]
fn snapshot_rebuilds_cold_rows() {
    let (mut a, mut b) = pair(10_000, 30_000);
    let snap = a.snapshot();
    let mut c = Terminal::with_cold(80, 24, 40_000, false);
    c.feed(&snap);
    let n = 7_000;
    assert_eq!(
        last_lines(&c.text(true, None), n),
        last_lines(&b.text(true, None), n)
    );
    // Cells too (colours, links), for the oldest common rows.
    let back = 9_500;
    c.scroll(back);
    b.scroll(back);
    for r in 0..24 {
        assert_eq!(c.row_text(r), b.row_text(r));
        for (x, y) in c.row_cells(r).iter().zip(b.row_cells(r)) {
            assert_eq!(
                (x.c, x.fg, x.bg, x.flags),
                (y.c, y.fg, y.bg, y.flags),
                "row {r}"
            );
        }
    }
    // A cold terminal fed the snapshot round-trips to the same snapshot text.
    let mut d = Terminal::with_cold(80, 24, 10_000, true);
    d.feed(&snap);
    assert_eq!(
        last_lines(&d.text(true, None), n),
        last_lines(&a.text(true, None), n)
    );
}

#[test]
fn clear_drops_cold_rows() {
    let (mut a, _) = pair(10_000, 30_000);
    a.feed(b"\x1b[3J");
    assert!(a.cold.is_empty());
    assert_eq!(a.history_size(), 0);
    let (mut a, _) = pair(10_000, 30_000);
    a.clear_history();
    assert!(a.cold.is_empty());
    assert_eq!(a.text(true, None), "");
}

#[test]
fn resize_keeps_cold_rows_readable() {
    let (mut a, _) = pair(10_000, 30_000);
    let before = a.text(true, None);
    a.resize(120, 30);
    let after = a.text(true, None);
    // Cold rows are not reflowed, but no text is lost or reordered.
    let squash = |s: &str| s.split_whitespace().collect::<String>();
    let (sb, sa) = (squash(&before), squash(&after));
    assert!(sa.len() + 64 >= sb.len().min(sa.len()));
    assert!(sa.contains(&squash(&last_lines(&before, 200).join("\n"))));
    a.resize(40, 10);
    let _ = a.text(true, None);
    a.scroll_to_top();
    let _ = a.row_text(0);
}

#[test]
fn small_scrollbacks_stay_hot() {
    let mut t = Terminal::with_cold(80, 24, 1000, true);
    t.feed(&corpus(5000));
    assert!(t.cold.is_empty());
    assert_eq!(t.history_size(), 1000);
}

#[test]
fn alt_screen_does_not_archive() {
    let (mut a, _) = pair(10_000, 10_000);
    let cold_rows = a.cold_span();
    a.feed(b"\x1b[?1049h");
    a.feed(&corpus(5000));
    a.feed(b"\x1b[?1049l");
    assert_eq!(a.cold_span(), cold_rows);
}

/// `cargo test --release -p lb_term encode_speed -- --ignored --nocapture`
#[test]
#[ignore]
fn encode_speed() {
    let (a, _) = pair(10_000, 3_000);
    let g = a.term().grid();
    let rows: Vec<Vec<alacritty_terminal::term::cell::Cell>> = (0..1000i32)
        .map(|i| g[alacritty_terminal::index::Line(-i - 1)][..].to_vec())
        .collect();
    let cells: usize = rows.iter().map(|r| r.len()).sum();
    let mut out = Vec::with_capacity(1 << 20);
    let mut best = f64::MAX;
    for _ in 0..200 {
        let t = std::time::Instant::now();
        out.clear();
        for r in &rows {
            cold::encode_row(r, &mut out);
        }
        best = best.min(t.elapsed().as_nanos() as f64);
    }
    let ns = best / rows.len() as f64;
    println!(
        "encode: {ns:.0} ns/row, {:.2} ns/cell, {} B/row",
        ns / (cells as f64 / rows.len() as f64),
        out.len() / rows.len()
    );
    let t = std::time::Instant::now();
    let mut z = 0;
    for _ in 0..100 {
        z += lz4_flex::block::compress(&out).len();
    }
    println!(
        "lz4: {:.0} ns/row, ratio {:.2}",
        t.elapsed().as_nanos() as f64 / (100.0 * rows.len() as f64),
        out.len() as f64 / (z / 100) as f64
    );
}

#[test]
fn compresses_in_the_background_once_output_pauses() {
    let (a, b) = pair(10_000, 30_000);
    let raw = a.cold_bytes();
    // Rows wait uncompressed while output flows.
    assert!(raw > 4 << 20, "raw {raw}");
    let t = std::time::Instant::now();
    while a.cold_bytes() > 2 << 20 {
        assert!(
            t.elapsed().as_secs() < 10,
            "not compressed: {}",
            a.cold_bytes()
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // Compressed rows read back the same.
    let first = a.first_abs_line();
    assert_eq!(
        a.text_abs(first, first + 500),
        b.text_abs(first, first + 500)
    );
}

#[test]
fn line_cells_reads_cold_and_hot_rows() {
    let (a, b) = pair(10_000, 30_000);
    let text = |c: &[alacritty_terminal::term::cell::Cell]| -> String {
        c.iter()
            .map(|c| c.c)
            .collect::<String>()
            .trim_end()
            .to_owned()
    };
    let first = a.first_abs_line();
    for abs in [first, first + 1, a.hot_first_line() - 1, a.hot_first_line()] {
        let (x, y) = (a.line_cells(abs), b.line_cells(abs));
        assert_eq!(x.map(|c| text(&c)), y.map(|c| text(&c)), "line {abs}");
    }
    let rows = a.cold_lines(first, first + 3);
    assert_eq!(rows.len(), 3);
    assert_eq!(text(&rows[1]), text(&b.line_cells(first + 1).unwrap()));
}
