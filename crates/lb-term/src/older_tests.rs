//! A client that has only some of the lines (older.rs): with the others it is the same, for every
//! reader, as the terminal they come from.

use super::*;
use crate::cold_tests::corpus;

/// What a client does for a pane, without the link.
struct Client {
    t: Terminal,
    scrollback: usize,
}

impl Client {
    /// Attached, with `lines` lines of history.
    fn new(server: &mut Terminal, lines: usize) -> Client {
        let scrollback = server.scrollback_limit();
        let mut t = Terminal::new(server.cols(), server.rows(), scrollback);
        t.set_replies(false);
        let first = server.snapshot_first(lines);
        t.feed_snapshot_at(&server.snapshot_last(lines), first);
        assert_eq!(t.top_line(), server.top_line());
        Client { t, scrollback }
    }

    /// Up to `lines` older lines. False when there are none.
    #[track_caller]
    fn more(&mut self, server: &mut Terminal, lines: i64) -> bool {
        let place = self.t.place();
        if place.above < 0 {
            *self = Client::new(server, lines as usize);
            return true;
        }
        let at = server.find_place(&place).expect("the place");
        let by = self.t.set_top_line(self.t.top_line() + at - place.line);
        assert_eq!(by, at - place.line, "{place:?}");
        if at == server.first_stored_line() {
            return false;
        }
        let (output, first) = server.snapshot_lines(at - lines..at);
        let mut older = Terminal::new(server.cols(), 1, self.scrollback);
        older.set_replies(false);
        older.feed_snapshot(&output);
        let end = older.top_line();
        assert_eq!(end, at - first, "{place:?}");
        let more = self.t.put_above(at, &mut older, 0..end);
        let now = self.t.first_stored_line();
        assert_eq!(now, first, "{more} above {at}, {place:?}");
        true
    }

    #[track_caller]
    fn all(&mut self, server: &mut Terminal, lines: i64) {
        while self.more(server, lines) {}
    }

    /// Attached again, with at most `lines` new lines. Returns what it could keep.
    fn again(&mut self, server: &mut Terminal, lines: usize) -> Option<Same> {
        let held = self.t.held();
        let same = held.as_ref().and_then(|h| server.find_held(h));
        let same = same.filter(|s| server.top_line() - s.end <= lines as i64);
        let lines = same.map_or(lines, |s| (server.top_line() - s.end) as usize);
        let mut new = Client::new(server, lines);
        if let Some((s, h)) = same.as_ref().zip(held) {
            assert!(new.t.take_held(&mut self.t, h.end, s));
            assert_eq!(new.t.first_stored_line(), s.first);
        }
        *self = new;
        same
    }
}

#[track_caller]
fn same(client: &mut Client, server: &mut Terminal) {
    if let Some(d) = client.t.difference(server, true) {
        panic!("{d}");
    }
    assert_eq!(client.t.text(true, None), server.text(true, None));
}

fn server(cols: u16, rows: u16, scrollback: usize, lines: usize) -> Terminal {
    let mut t = Terminal::new(cols, rows, scrollback);
    t.feed(&corpus(0, lines));
    t
}

/// A picture of 16 x 32 pixels, all of them `shade`.
fn picture(id: u32, shade: u8) -> String {
    use base64::Engine as _;
    let px = base64::engine::general_purpose::STANDARD.encode([shade; 16 * 32 * 4]);
    format!("\x1b_Ga=T,q=2,f=32,s=16,v=32,i={id};{px}\x1b\\")
}

#[test]
fn part_after_part_until_it_is_all_there() {
    for (scrollback, lines, compact) in
        [(5000, 3000, true), (2000, 4000, true), (5000, 1500, false)]
    {
        let mut s = server(80, 24, scrollback, lines);
        if compact {
            s.compact();
        }
        let mut c = Client::new(&mut s, 200);
        assert_eq!(c.t.history_size(), 200);
        for step in [1, 63, 64, 65, 300, 700] {
            let had = c.t.history_size();
            assert!(c.more(&mut s, step));
            assert_eq!(c.t.history_size(), had + step as usize);
        }
        // Output goes on meanwhile.
        for t in [&mut s, &mut c.t] {
            t.feed(&corpus(lines, 77));
        }
        c.all(&mut s, 1000);
        same(&mut c, &mut s);
        assert!(c.t.snapshot() == s.snapshot());
        // And afterwards it goes on as one.
        for t in [&mut s, &mut c.t] {
            t.feed(&corpus(lines + 77, 500));
            t.compact();
        }
        same(&mut c, &mut s);
    }
}

#[test]
fn older_lines_come_with_the_view_scrolled_up() {
    let mut s = server(80, 24, 5000, 3000);
    let mut c = Client::new(&mut s, 100);
    c.t.scroll_to_top();
    let before = c.t.row_text(0);
    let line = c.t.viewport_to_abs(0);
    assert!(c.more(&mut s, 400));
    assert_eq!(c.t.row_text(0), before);
    assert_eq!(c.t.viewport_to_abs(0), line);
    c.t.scroll(350);
    let mut whole = Client::new(&mut s, usize::MAX);
    whole.t.scroll(100 + 350);
    assert_eq!(c.t.row_text(0), whole.t.row_text(0));
    assert_eq!(c.t.viewport_to_abs(0), whole.t.viewport_to_abs(0));
}

#[test]
fn behind_the_alternate_screen() {
    let mut s = server(80, 24, 5000, 3000);
    s.feed(b"\x1b[?1049h\x1b[Han editor");
    let mut c = Client::new(&mut s, 100);
    c.all(&mut s, 800);
    assert_eq!(c.t.row_text(0), "an editor");
    for t in [&mut s, &mut c.t] {
        t.feed(b"\x1b[?1049l");
    }
    same(&mut c, &mut s);
}

#[test]
fn another_width_wraps_the_first_line_in_another_way() {
    for (cols, first) in [(61, 200), (100, 203), (33, 201), (200, 60)] {
        let mut s = server(80, 24, 6000, 2500);
        // Begins in the middle of a long line, for some of them.
        let mut c = Client::new(&mut s, first);
        for t in [&mut s, &mut c.t] {
            t.resize(cols, 20);
            t.feed(&corpus(2500, 10));
        }
        c.all(&mut s, 500);
        same(&mut c, &mut s);
    }
}

#[test]
fn nothing_but_the_end_of_a_line_that_has_no_end() {
    let mut s = Terminal::new(80, 24, 5000);
    s.feed("0123456789 ".repeat(9000).as_bytes());
    let mut c = Client::new(&mut s, 100);
    c.all(&mut s, 300);
    same(&mut c, &mut s);
}

#[test]
fn pictures_come_with_the_lines_they_begin_in() {
    let mut s = Terminal::new(80, 24, 5000);
    for i in 0..30u32 {
        s.feed(&corpus(i as usize * 40, 40));
        s.feed(picture(100 + i % 25, i as u8).as_bytes());
        s.feed(b"\r\n");
        if i % 5 == 0 {
            // Hung on the one before.
            let child = format!("\x1b_Ga=p,q=2,i={},p=7\x1b\\", 100 + i % 25);
            s.feed(child.as_bytes());
        }
    }
    let mut c = Client::new(&mut s, 50);
    let few = c.t.graphics().placements().len();
    assert!(few < 5, "{few}");
    c.all(&mut s, 170);
    same(&mut c, &mut s);
    assert_eq!(
        c.t.graphics().placements().len(),
        s.graphics().placements().len()
    );
    for i in s.graphics().images() {
        let mine = c.t.graphics().image(i.id).expect("the picture");
        assert!(mine.data.rgba == i.data.rgba);
    }
    // One that was replaced while the client was away is not taken for the old one.
    s.feed(picture(110, 200).as_bytes());
    let kept = c.again(&mut s, 500).unwrap();
    let old = c.t.graphics().image(110).unwrap();
    assert_eq!(old.data.rgba[0], 200);
    assert!(kept.first > 0, "{kept:?}");
    c.all(&mut s, 1000);
    same(&mut c, &mut s);
}

#[test]
fn a_client_that_comes_back_gets_only_what_is_new() {
    let mut s = server(80, 24, 5000, 3000);
    let mut c = Client::new(&mut s, 3000);
    c.all(&mut s, 1000);
    // Nothing happened.
    let kept = c.again(&mut s, 1000).unwrap();
    assert_eq!((kept.first, kept.end), (0, s.top_line()));
    same(&mut c, &mut s);
    s.feed(&corpus(3000, 300));
    let end = c.t.top_line();
    let kept = c.again(&mut s, 1000).unwrap();
    assert_eq!((kept.first, kept.end, kept.skip), (0, end, 0));
    same(&mut c, &mut s);
    // Too much for one snapshot: only the newest lines, and the others when they are wanted.
    s.feed(&corpus(3300, 1500));
    assert_eq!(c.again(&mut s, 1000), None);
    assert_eq!(c.t.history_size(), 1000);
    c.all(&mut s, 1000);
    same(&mut c, &mut s);
    // The scrollback is full by now: the oldest lines went.
    s.feed(&corpus(4800, 900));
    let kept = c.again(&mut s, 2000).unwrap();
    assert!(kept.first >= s.first_stored_line());
    c.all(&mut s, 1000);
    same(&mut c, &mut s);
    s.feed(b"\x1b[3J");
    assert_eq!(c.again(&mut s, 1000), None);
    same(&mut c, &mut s);
}

#[test]
fn a_server_that_counts_from_another_line() {
    let mut s = server(80, 24, 5000, 3000);
    let mut c = Client::new(&mut s, 2000);
    let mut restarted = Terminal::new(80, 24, 5000);
    restarted.feed(b"something before\r\n");
    restarted.feed(&corpus(0, 3100));
    let kept = c.again(&mut restarted, 1000).unwrap();
    assert_eq!(kept.end - kept.first, 2000);
    c.all(&mut restarted, 1000);
    same(&mut c, &mut restarted);
    // Older lines are found as well.
    let mut c = Client::new(&mut s, 500);
    c.all(&mut restarted, 700);
    assert_eq!(c.t.first_stored_line(), 0);
}

#[test]
fn the_screen_grew_and_shrank_meanwhile() {
    for rows in [10, 40, 60] {
        let mut s = server(80, 24, 5000, 1000);
        let mut c = Client::new(&mut s, 5000);
        s.resize(80, rows);
        let kept = c.again(&mut s, 500).unwrap();
        assert_eq!(kept.first, 0, "{rows}: {kept:?}");
        same(&mut c, &mut s);
    }
    // Another width: nothing is the same.
    let mut s = server(80, 24, 5000, 1000);
    let mut c = Client::new(&mut s, 5000);
    s.resize(79, 24);
    assert_eq!(c.again(&mut s, 500), None);
    c.all(&mut s, 500);
    same(&mut c, &mut s);
}

#[test]
fn lines_that_are_all_the_same() {
    let mut s = Terminal::new(80, 24, 3000);
    s.feed(&b"y\r\n".repeat(2000));
    let mut c = Client::new(&mut s, 100);
    c.all(&mut s, 300);
    same(&mut c, &mut s);
    s.feed(&b"y\r\n".repeat(400));
    c.again(&mut s, 500).unwrap();
    same(&mut c, &mut s);
}

#[test]
fn blocks_keep_their_lines() {
    let command = |i: usize| {
        format!(
            "\x1b]133;A\x07$ \x1b]133;B\x07make {i}\r\n\x1b]133;C\x07{}\x1b]133;D;{}\x07",
            "output\r\n".repeat(50 + i),
            i % 2
        )
    };
    let mut s = Terminal::new(80, 24, 5000);
    for i in 0..20 {
        s.feed(command(i).as_bytes());
    }
    let mut c = Client::new(&mut s, 5000);
    c.t.import_blocks(&s.blocks(), 0);
    for i in 20..23 {
        s.feed(command(i).as_bytes());
    }
    let mut old = std::mem::replace(&mut c, Client::new(&mut s, 200));
    let held = old.t.held().unwrap();
    let kept = s.find_held(&held).unwrap();
    assert!(
        !c.t.take_held(&mut old.t, held.end, &kept),
        "there is a gap"
    );
    assert_eq!(c.t.first_stored_line(), s.top_line() - 200);
    let new = (s.top_line() - kept.end) as usize;
    let mut c = Client::new(&mut s, new);
    let sent: Vec<Block> = s
        .blocks()
        .into_iter()
        .filter(|b| b.output_end.is_none_or(|e| e >= kept.end))
        .collect();
    c.t.import_blocks(&sent, 0);
    assert!(c.t.take_held(&mut old.t, held.end, &kept));
    // Where it is, how it ended, and what it was.
    type Plain = ([i64; 3], Option<i64>, Option<i32>, Option<String>);
    let plain = |t: &Terminal| -> Vec<Plain> {
        let of = |b: &Block| {
            let lines = [b.prompt_line, b.cmd_line, b.output_start];
            (lines, b.output_end, b.exit_code, b.command.clone())
        };
        t.blocks_iter().map(of).collect()
    };
    assert_eq!(plain(&c.t), plain(&s));
    let by = c.t.set_top_line(c.t.top_line() + 1000);
    assert_eq!(by, 1000);
    for (a, b) in plain(&c.t).iter().zip(plain(&s)) {
        assert_eq!((a.0[0], a.1), (b.0[0] + 1000, b.1.map(|e| e + 1000)));
    }
}

#[test]
fn numbers_never_fall_below_zero() {
    let mut s = server(80, 24, 5000, 400);
    let mut t = Terminal::new(80, 24, 5000);
    t.feed_snapshot(&s.snapshot_last(100));
    // Nobody told it which lines these are.
    assert_eq!(t.first_stored_line(), 0);
    let (output, _) = s.snapshot_lines(0..s.top_line() - 100);
    let mut older = Terminal::new(80, 1, 5000);
    older.feed_snapshot(&output);
    let end = older.top_line();
    assert_eq!(t.put_above(0, &mut older, 0..end), end as usize);
    assert_eq!(t.text(true, None), s.text(true, None));
    assert_eq!(t.first_stored_line(), 0);
    assert_eq!(t.set_top_line(-5), 0);
    assert_eq!(t.set_top_line(i64::MIN + 1), 0);
}

#[test]
fn there_is_only_so_much_room() {
    let mut s = server(80, 24, 5000, 3000);
    let mut c = Client::new(&mut s, 100);
    c.scrollback = 250;
    c.t.set_scrollback(250);
    let place = c.t.place();
    let (output, _) = s.snapshot_lines(place.line - 1000..place.line);
    let mut older = Terminal::new(80, 1, 5000);
    older.feed_snapshot(&output);
    let end = older.top_line();
    assert_eq!(c.t.put_above(place.line, &mut older, 0..end), 150);
    let mut whole = Client::new(&mut s, usize::MAX);
    whole.t.set_scrollback(250);
    assert_eq!(c.t.text(true, None), whole.t.text(true, None));
    assert_eq!(
        c.t.put_above(c.t.first_stored_line(), &mut older, 0..end),
        0
    );
}

#[test]
fn what_does_not_fit_is_left_alone() {
    let mut s = server(80, 24, 5000, 1000);
    let mut c = Client::new(&mut s, 100);
    let text = c.t.text(true, None);
    let first = c.t.first_stored_line();
    let mut other = server(60, 1, 5000, 300);
    let end = other.top_line();
    assert_eq!(c.t.put_above(first, &mut other, 0..end), 0, "another width");
    let mut other = server(80, 1, 5000, 300);
    let end = other.top_line();
    for (at, lines) in [
        (first - 1, 0..end),
        (c.t.top_line() + 1, 0..end),
        (first, 0..end + 1),
        (first, end..end),
        (first, end..0),
        (first, i64::MIN..i64::MAX),
    ] {
        assert_eq!(
            c.t.put_above(at, &mut other, lines.clone()),
            0,
            "{at} {lines:?}"
        );
    }
    assert_eq!(c.t.text(true, None), text);
}

/// Two commands ran while this terminal got none of the marks: their blocks come later, between the
/// ones it saw.
#[test]
fn missing_blocks_come_in_between() {
    let (mut s, mut c) = (Terminal::new(80, 6, 5000), Terminal::new(80, 6, 5000));
    let ran = |i: usize| {
        let (a, b, c) = ("\x1b]133;A\x07", "\x1b]133;B\x07", "\x1b]133;C\x07");
        format!("{a}$ {b}cmd{i}\r\n{c}{i}\r\n\x1b]133;D;{i}\x07")
    };
    let ends = |t: &Terminal| -> Vec<(i64, Option<i32>)> {
        let of = |b: &Block| (b.prompt_line, b.exit_code);
        t.blocks_iter().map(of).collect()
    };
    let feed = |s: &mut Terminal, c: &mut Terminal, text: &str| {
        s.feed(text.as_bytes());
        c.feed(text.as_bytes());
    };
    (0..3).for_each(|i| feed(&mut s, &mut c, &ran(i)));
    for i in 3..5 {
        s.feed(ran(i).as_bytes());
        c.feed(format!("$ cmd{i}\r\n{i}\r\n").as_bytes());
    }
    feed(&mut s, &mut c, &ran(5));
    feed(&mut s, &mut c, "\x1b]133;A\x07$ \x1b]133;B\x07");
    let all = ends(&s);
    assert_eq!(all.len(), 7);
    assert_eq!(ends(&c), [&all[..3], &all[5..]].concat());
    // What the server has seen since then is still to come here.
    (6..9).for_each(|i| drop(s.feed(ran(i).as_bytes())));
    assert_eq!(c.import_blocks(&s.blocks(), 0), 2);
    assert_eq!(ends(&c), all);
    assert_eq!(c.import_blocks(&s.blocks(), 0), 0);
    c.feed(b"cmd6\r\n\x1b]133;C\x076\r\n\x1b]133;D;6\x07");
    assert_eq!(ends(&c).last(), Some(&(all[6].0, Some(6))));
}

/// A search that goes on while lines come, above and below, finds what a new one finds.
#[test]
fn a_search_goes_on_above() {
    use crate::search::Search;
    for (pattern, limit) in [
        ("er", 0),
        ("^[a-z]+", 0),
        ("[^ ]$", 0),
        ("e", 40),
        ("가|0", 0),
    ] {
        for step in [1, 9, 400] {
            let mut s = server(30, 6, 3000, 700);
            let mut c = Client::new(&mut s, 10);
            let mut found = Search::new(pattern, None).unwrap();
            if limit > 0 {
                found.limit = limit;
            }
            for i in 1.. {
                let below = c.t.place().line;
                let more = c.more(&mut s, 23 * i);
                found.more_above(&c.t, below);
                if i % 3 == 0 && found.is_done() {
                    let from = c.t.top_line();
                    for t in [&mut s, &mut c.t] {
                        t.feed(&corpus(i as usize, 9));
                    }
                    found.refresh(&c.t, Some(from));
                }
                for _ in 0..i % 5 {
                    found.step(&c.t, step);
                }
                if !more {
                    break;
                }
            }
            found.run(&c.t);
            let mut new = Search::new(pattern, None).unwrap();
            new.limit = found.limit;
            new.run(&c.t);
            if limit > 0 {
                // Which ones depends on what was there first.
                assert_eq!((found.count(), new.count()), (limit, limit));
            } else {
                assert_eq!(found.matches(), new.matches(), "{pattern} {step}");
                assert!(found.count() > 100, "{pattern}: {}", found.count());
            }
        }
    }
}

/// Lines come above twice and more often while what is new below is still being searched: no lines
/// in between are left out.
#[test]
fn a_search_leaves_out_no_lines_that_came_meanwhile() {
    use crate::search::Search;
    for times in 1..5 {
        let mut s = server(30, 6, 3000, 700);
        let mut c = Client::new(&mut s, 10);
        let mut found = Search::new("er", None).unwrap();
        found.run(&c.t);
        let from = c.t.top_line();
        for t in [&mut s, &mut c.t] {
            t.feed(&corpus(1, 90));
        }
        found.refresh(&c.t, Some(from));
        for _ in 0..times {
            assert!(!found.step(&c.t, 1));
            let below = c.t.place().line;
            assert!(c.more(&mut s, 90));
            found.more_above(&c.t, below);
        }
        found.run(&c.t);
        let mut new = Search::new("er", None).unwrap();
        new.run(&c.t);
        assert_eq!(found.matches(), new.matches(), "{times} times");
    }
}

/// Clearing a blank screen moves nothing up, however many lines there are above it, and wherever.
#[test]
fn a_blank_screen_is_cleared() {
    let (mut empty, mut packed) = (Terminal::new(80, 24, 1000), server(80, 24, 1000, 300));
    packed.feed(b"\x1b[H\x1b[2J");
    let mut unpacked = Client::new(&mut packed, usize::MAX).t;
    let mut few = Client::new(&mut packed, 0).t;
    packed.compact();
    for t in [&mut empty, &mut packed, &mut unpacked, &mut few] {
        let top = t.top_line();
        for clear in ["\x1b[0m\x1b[H\x1b[2J", "\x1b[41m\x1b[2J\x1b[H"] {
            t.feed(clear.as_bytes());
            assert_eq!(t.top_line(), top);
        }
        // It gets the colour all the same.
        let red = Color::Named(alacritty_terminal::vte::ansi::NamedColor::Red);
        let mut rows = t.rows_view();
        assert!((0..24).all(|r| rows.row(r).iter().all(|c| c.bg == red)));
    }
    same(&mut Client::new(&mut packed, usize::MAX), &mut unpacked);
}

#[test]
fn nonsense_is_not_found() {
    let mut s = server(80, 24, 5000, 1000);
    let mut c = Client::new(&mut s, 1000);
    let good = c.t.held().unwrap();
    assert!(s.find_held(&good).is_some());
    let bad = |f: &dyn Fn(&mut Held)| {
        let mut h = good.clone();
        f(&mut h);
        h
    };
    for h in [
        bad(&|h| h.cols = 81),
        bad(&|h| h.sums.clear()),
        bad(&|h| h.sums.push('0')),
        bad(&|h| h.sums = h.sums.replace(['a', 'b', '1'], "é")),
        bad(&|h| h.sums = "+".repeat(h.sums.len())),
        bad(&|h| h.lines = usize::MAX),
        bad(&|h| h.lines = 0),
        bad(&|h| {
            h.lines = 0;
            h.sums.clear()
        }),
        bad(&|h| h.end = i64::MIN),
        bad(&|h| h.sums = "0123456789abcdef".repeat(h.sums.len() / 16)),
    ] {
        assert_eq!(s.find_held(&h), None, "{h:?}");
    }
    // A wrong number alone does not matter.
    for end in [i64::MAX, -1, 0, 12_345_678] {
        assert!(s.find_held(&bad(&|h| h.end = end)).is_some());
    }
    let good = c.t.place();
    for (line, above) in [(i64::MAX, 0), (i64::MIN, i64::MAX), (0, i64::MIN), (-1, -1)] {
        let mut p = Place {
            line,
            above,
            ..good.clone()
        };
        let found = s.find_place(&p);
        assert!(
            found.is_none() || found == Some(good.line),
            "{p:?}: {found:?}"
        );
        p.lines = 0;
        assert_eq!(s.find_place(&p), None);
        p.lines = usize::MAX;
        assert_eq!(s.find_place(&p), None);
        p.lines = good.lines;
        p.sum = "g".repeat(16);
        assert_eq!(s.find_place(&p), None);
    }
    // Upside down, as a client could ask.
    let (from, to) = (i64::MAX, i64::MIN);
    let (output, first) = s.snapshot_lines(from..to);
    assert_eq!(first, s.first_stored_line());
    let mut t = Terminal::new(80, 1, 100);
    t.feed_snapshot(&output);
    assert_eq!(t.history_size(), 0);
}

/// What was done, for when it ends in a panic.
struct Trail(Vec<String>);

impl Trail {
    fn step(&mut self, what: u64, c: &mut Terminal, s: &Terminal) {
        let p = c.place();
        self.0.push(format!(
            "{}: {}x{}, first {} / {}, top {} / {}, place {} ({} above, {} lines); then {what}",
            self.0.len(),
            c.cols(),
            c.rows(),
            c.first_stored_line(),
            s.first_stored_line(),
            c.top_line(),
            s.top_line(),
            p.line,
            p.above,
            p.lines,
        ));
    }
}

impl Drop for Trail {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("{}", self.0.join("\n"));
        }
    }
}

/// The first row of the screen that is not the same in both.
fn other_row(a: &Terminal, b: &Terminal) -> Option<i32> {
    let (mut x, mut y) = (a.rows_view(), b.rows_view());
    (0..i32::from(a.rows())).find(|&r| !crate::exact::row_eq(x.row(r), y.row(r)))
}

/// Whatever happens, in whatever order: with all lines loaded, the client is the server. `LB_SEEDS`
/// lives instead of 12, from number `LB_FIRST` on.
#[test]
fn a_long_life_at_a_slow_link() {
    let env = |name: &str, or: u64| std::env::var(name).map_or(or, |n| n.parse().unwrap());
    let first = env("LB_FIRST", 0);
    for seed in first..first + env("LB_SEEDS", 12) {
        let mut x = u64::wrapping_mul(seed, 0x9E37_79B9_7F4A_7C15) | 1;
        let mut next = move |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) % n
        };
        let scrollback = 300 + next(3000) as usize;
        let mut s = Terminal::new(80, 24, scrollback);
        let mut printed = 0;
        let mut c = Client::new(&mut s, 100);
        let mut trail = Trail(vec![format!("seed {seed}, {scrollback} lines")]);
        for step in 0..60 {
            let what = next(12);
            trail.step(what, &mut c.t, &s);
            match what {
                0..=3 => {
                    let n = next(400) as usize;
                    let out = corpus(printed, n);
                    printed += n;
                    for t in [&mut s, &mut c.t] {
                        t.feed(&out);
                    }
                }
                4 => {
                    // The connection breaks, and things go on.
                    let n = next(500) as usize;
                    s.feed(&corpus(printed, n));
                    printed += n;
                    c.again(&mut s, 1 + next(600) as usize);
                }
                5 => {
                    c.again(&mut s, 1 + next(600) as usize);
                }
                6 => c = Client::new(&mut s, next(300) as usize),
                7 | 8 => {
                    c.more(&mut s, 1 + next(500) as i64);
                }
                9 => {
                    let (cols, rows) = (20 + next(120) as u16, 2 + next(50) as u16);
                    s.resize(cols, rows);
                    if !c.t.resize_mirror(cols, rows) {
                        c = Client::new(&mut s, 100);
                    }
                }
                10 => {
                    let clear: &[u8] = match next(4) {
                        0 => b"\x1b[3J",
                        1 => b"\x1b[H\x1b[2J",
                        2 => b"\x1bc",
                        _ => b"\x1b[?1049h\x1b[?1049l",
                    };
                    for t in [&mut s, &mut c.t] {
                        t.feed(clear);
                    }
                }
                _ => match next(3) {
                    0 => s.compact(),
                    1 => c.t.compact(),
                    _ => c.t.scroll(next(2000) as i32 - 1000),
                },
            }
            let (mine, screen) = (c.t.text(false, None), s.text(false, None));
            assert_eq!(mine, screen, "seed {seed}, step {step}");
            assert_eq!(other_row(&c.t, &s), None, "seed {seed}, step {step}");
        }
        c.t.scroll_to_bottom();
        c.all(&mut s, 400);
        same(&mut c, &mut s);
    }
}
