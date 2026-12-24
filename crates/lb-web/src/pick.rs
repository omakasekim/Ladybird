//! Text by absolute line: the client's selection, double and triple clicks, links and the
//! screen reader's copy of the output. Absolute lines ([`Emu::screen_top`]) stay with their text
//! while output scrolls; viewport rows do not.

use crate::emu::{Emu, Line, flags};

/// A place between cells: absolute line, column.
pub type Pos = (i64, usize);

/// Characters that end a word on a double click. `:` `/` `.` `-` `_` `~` `@` do not, so that
/// paths, addresses and `file:line` come whole.
const WORD_END: &str = " \t,│`|\"'()[]{}<>;\u{a0}";
/// Lines a wrapped line may have before we stop looking for its ends.
const MAX_WRAP: i64 = 200;

impl Emu {
    /// The line with this absolute number; None when it is evicted or below the screen. The
    /// alternate screen has its rows only, from 0.
    pub fn abs_line(&self, abs: i64) -> Option<&Line> {
        let row = abs - self.screen_top();
        if row >= 0 {
            return self.screen_line(usize::try_from(row).ok()?);
        }
        if self.alt_active() {
            return None;
        }
        self.history_line(usize::try_from(abs - self.first_abs_line()).ok()?)
    }

    /// Text from `a` to `b` (exclusive), in either order. Wrapped lines are joined.
    pub fn text_abs(&self, a: Pos, b: Pos) -> String {
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        let first = if self.alt_active() {
            0
        } else {
            self.first_abs_line()
        };
        let mut out = String::new();
        // A start that was evicted: from the oldest line that is left.
        let from = a.0.max(first);
        let last = b.0.min(self.screen_top() + self.rows() as i64 - 1);
        for l in from..=last {
            let Some(line) = self.abs_line(l) else { break };
            let c0 = if l == a.0 { a.1 } else { 0 };
            let c1 = if l == b.0 { b.1 } else { self.cols() };
            out.push_str(&line.text_range(c0, c1));
            if l != last && !line.wrapped {
                out.push('\n');
            }
        }
        out
    }

    /// First and last line of the wrapped line that `abs` is part of.
    fn wrapped_block(&self, abs: i64) -> (i64, i64) {
        let wraps = |l: i64| self.abs_line(l).is_some_and(|x| x.wrapped);
        let (mut top, mut end) = (abs, abs);
        while abs - top < MAX_WRAP && wraps(top - 1) {
            top -= 1;
        }
        while end - abs < MAX_WRAP && wraps(end) && self.abs_line(end + 1).is_some() {
            end += 1;
        }
        (top, end)
    }

    /// The whole (wrapped) line at `abs`: start and end.
    pub fn line_at(&self, abs: i64) -> Option<(Pos, Pos)> {
        self.abs_line(abs)?;
        let (top, end) = self.wrapped_block(abs);
        Some(((top, 0), (end, self.cols())))
    }

    /// The web address at a cell, else the word there; None on blank space. The flag says
    /// which it is.
    pub fn word_at(&self, abs: i64, col: usize) -> Option<(Pos, Pos, bool)> {
        self.abs_line(abs)?;
        let (top, end) = self.wrapped_block(abs);
        // The characters of the wrapped line with the cells they take.
        let mut chars: Vec<(char, Pos, usize)> = Vec::new();
        let mut at = None;
        for l in top..=end {
            for (c, cell) in self.abs_line(l)?.cells.iter().enumerate() {
                if cell.flags & flags::SPACER != 0 {
                    // The right half of a wide character belongs to it.
                    if let Some(last) = chars.last_mut() {
                        last.2 = 2;
                    }
                } else if cell.flags & flags::LEADING_SPACER == 0 {
                    chars.push((cell.ch, (l, c), 1));
                }
                if (l, c) == (abs, col) {
                    at = chars.len().checked_sub(1);
                }
            }
        }
        let at = at?;
        let span = |a: usize, b: usize| {
            let (_, (l, c), w) = chars[b];
            (chars[a].1, (l, c + w))
        };
        if let Some((a, b)) = url_around(&chars, at) {
            let (s, e) = span(a, b);
            return Some((s, e, true));
        }
        let ends = |c: char| WORD_END.contains(c) || c.is_whitespace();
        if ends(chars[at].0) {
            return None;
        }
        let a = (0..at)
            .rev()
            .find(|&i| ends(chars[i].0))
            .map_or(0, |i| i + 1);
        let b = (at..chars.len())
            .find(|&i| ends(chars[i].0))
            .unwrap_or(chars.len())
            - 1;
        let (s, e) = span(a, b);
        Some((s, e, false))
    }
}

/// The `http(s)://` address that covers character `at`: first and last index.
fn url_around(chars: &[(char, Pos, usize)], at: usize) -> Option<(usize, usize)> {
    let stop = |c: char| c.is_whitespace() || c.is_control() || "<>\"`{}|\\^│".contains(c);
    if stop(chars[at].0) {
        return None;
    }
    let a = (0..at)
        .rev()
        .find(|&i| stop(chars[i].0))
        .map_or(0, |i| i + 1);
    let b = (at..chars.len())
        .find(|&i| stop(chars[i].0))
        .unwrap_or(chars.len());
    let starts = |i: usize| {
        ["https://", "http://"].iter().any(|p| {
            p.chars()
                .enumerate()
                .all(|(k, c)| i + k < b && chars[i + k].0.eq_ignore_ascii_case(&c))
        })
    };
    // The last scheme at or before the cell: `a=https://x` starts at the h.
    let start = (a..=at).rev().find(|&i| starts(i))?;
    let mut end = b;
    // Punctuation after an address is the sentence's; a closing bracket too, unless the
    // address opened it.
    while end > start {
        let c = chars[end - 1].0;
        let count = |x: char| chars[start..end].iter().filter(|y| y.0 == x).count();
        let drop = match c {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' => true,
            ')' => count(')') > count('('),
            ']' => count(']') > count('['),
            _ => false,
        };
        if !drop {
            break;
        }
        end -= 1;
    }
    let scheme = if chars[start + 4].0.eq_ignore_ascii_case(&'s') {
        8
    } else {
        7
    };
    (end > start + scheme && at < end).then(|| (start, end - 1))
}

#[cfg(test)]
mod tests {
    use crate::WebTerm;

    fn term(cols: u16, rows: u16, s: &str) -> WebTerm {
        let mut t = WebTerm::new(cols, rows, 100);
        t.feed(s.as_bytes());
        t
    }

    fn word(t: &WebTerm, line: i64, col: usize) -> Option<(String, bool)> {
        let (a, b, url) = t.emu().word_at(line, col)?;
        Some((t.emu().text_abs(a, b), url))
    }

    #[test]
    fn words_and_addresses() {
        let t = term(
            60,
            4,
            "see (https://a.example/x_(1)?q=2), src/main.rs:12 한글 'b'\r\n\
             url=http://h/. https:// HTTPS://B.example!",
        );
        let w = |l, c| word(&t, l, c);
        let url = Some(("https://a.example/x_(1)?q=2".to_string(), true));
        assert_eq!(w(0, 5), url);
        assert_eq!(w(0, 30), url);
        assert_eq!(w(0, 4), None, "the bracket before it");
        assert_eq!(w(0, 0), Some(("see".into(), false)));
        assert_eq!(w(0, 40), Some(("src/main.rs:12".into(), false)));
        for c in 50..54 {
            assert_eq!(w(0, c), Some(("한글".into(), false)), "{c}");
        }
        assert_eq!(w(0, 3), None);
        assert_eq!(w(0, 59), None, "blank space");
        assert_eq!(w(1, 5), Some(("http://h/".into(), true)));
        assert_eq!(w(1, 1), Some(("url=http://h/.".into(), false)));
        assert_eq!(w(1, 17), Some(("https://".into(), false)), "no host");
        assert_eq!(w(1, 30), Some(("HTTPS://B.example".into(), true)));
        assert_eq!(w(9, 0), None);
        assert_eq!(w(-1, 0), None);
    }

    #[test]
    fn an_address_over_several_rows_is_one() {
        let long = format!("https://a.example/{}", "k".repeat(50));
        let t = term(20, 6, &format!("go {long} end"));
        for (l, c) in [(0, 3), (1, 0), (2, 19), (3, 5)] {
            assert_eq!(word(&t, l, c), Some((long.clone(), true)), "{l},{c}");
        }
        let (a, b) = t.emu().line_at(2).unwrap();
        assert_eq!(t.emu().text_abs(a, b), format!("go {long} end"));
        assert_eq!(a, (0, 0));
        // A line that ends exactly at the edge is not joined with the next.
        let t = term(5, 4, "abcde\r\nfghij");
        assert_eq!(word(&t, 0, 2), Some(("abcde".into(), false)));
        assert_eq!(t.emu().text_abs((1, 5), (0, 0)), "abcde\nfghij");
    }

    #[test]
    fn lines_keep_their_number_while_output_scrolls() {
        let mut t = term(20, 3, "one\r\ntwo\r\nthree");
        let e = |t: &WebTerm, l: i64| t.emu().text_abs((l, 0), (l, 20));
        assert_eq!(e(&t, 1), "two");
        for i in 0..90 {
            t.feed(format!("\r\nn{i}").as_bytes());
        }
        assert_eq!((e(&t, 1), e(&t, 3)), ("two".into(), "n0".into()));
        // Evicted: the text starts with the oldest line there is.
        for i in 90..200 {
            t.feed(format!("\r\nn{i}").as_bytes());
        }
        assert_eq!(e(&t, 1), "");
        let all = t.emu().text_abs((0, 0), (i64::MAX, 0));
        assert_eq!(all.lines().count(), 103);
        assert!(all.starts_with("n97\n") && all.ends_with("n199"), "{all}");
        // The alternate screen has lines of its own.
        t.feed(b"\x1b[?1049h\x1b[Hvim");
        assert_eq!(e(&t, 0), "vim");
        assert_eq!(e(&t, -1), "");
        t.feed(b"\x1b[?1049l");
        assert_eq!(e(&t, 202), "n199");
    }
}
