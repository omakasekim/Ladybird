//! What a new program finds in a pane where another one ran before (restart, restore, import).
//!
//! A program that is killed leaves its modes behind: the alternate screen, margins, mouse
//! reporting, a hidden cursor, keyboard protocols, changed colours. The next one would have to live with
//! them. [`SANE`] is output that puts them back, so every attached client follows; the text on
//! the primary screen and the scrollback stay, and so does the cursor.

/// Resets the modes of a dead program. The alternate screen goes as it does when a program
/// leaves it.
pub const SANE: &[u8] = b"\
\x18\x1b\\\x1b[?2026l\
\x1b[<255u\
\x1b[0m\x1b7\x1b[?1049l\x1b[?69l\x1b8\
\x1b[<255u\x1b[>4;0m\
\x1b[!p\x1b[0\"q\x1b]8;;\x1b\\\
\x1b[?45l\x1b[?1045l\x1b[?42l\x1b[?80l\
\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?1015l\x1b[?1016l\
\x1b[?1004l\x1b[?1007h\x1b[?2004l\
\x1b[20l\x1b[?5W\x1b[0 q\
\x1b[8h\x1b[0 k\x1b[?2500l\x1b[?2501l\
\x1b]104\x1b\\\x1b]110\x1b\\\x1b]111\x1b\\\x1b]112\x1b\\";

/// Moves the cursor to the last row with text when there is some below it (menus, status lines
/// and input boxes of the dead program), so that what comes next does not overwrite it. Needs a
/// terminal that has seen [`SANE`].
pub fn below_text(t: &lb_term::Terminal) -> Vec<u8> {
    let Some(cursor) = t.cursor().row else {
        return Vec::new();
    };
    match (cursor + 1..usize::from(t.rows()))
        .rev()
        .find(|&r| !t.row_text(r).trim().is_empty())
    {
        Some(last) => format!("\x1b[{}B", last - cursor).into_bytes(),
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb_term::Terminal;

    /// The state after `SANE` is that of a terminal that only ever got `text`.
    fn same_as_fresh(left_behind: &[u8], text: &[u8]) {
        // Where the alternate screen's own saved cursor is does not matter.
        let forget = b"\x1b[?1049h\x1b[H\x1b7\x1b[?1049l\x1b[!p";
        let what = String::from_utf8_lossy(left_behind).into_owned();
        let mut a = Terminal::new(20, 6, 100);
        a.feed(left_behind);
        a.feed(SANE);
        a.feed(forget);
        a.forget_stale_repeat();
        let mut b = Terminal::new(20, 6, 100);
        b.feed(text);
        // The saved cursor is at home after DECSTR in both.
        b.feed(b"\x1b[!p");
        b.feed(forget);
        b.forget_stale_repeat();
        assert_eq!(a.difference(&mut b, false), None, "after {what:?}");
        // The same through a client that starts from a snapshot.
        let mut c = Terminal::new(20, 6, 100);
        c.feed_snapshot(&b.snapshot());
        c.forget_stale_repeat();
        assert_eq!(a.difference(&mut c, false), None, "snapshot after {what:?}");
    }

    #[test]
    fn every_mode_is_put_back() {
        let modes: &[&[u8]] = &[
            b"\x1b[2;4r\x1b[2;3H",
            b"\x1b[?69h\x1b[3;9s\x1b[2;3H",
            b"\x1b[?6h\x1b[2;3H",
            b"\x1b[?9h",
            b"\x1b[?1000h\x1b[?1006h",
            b"\x1b[?1002h\x1b[?1005h",
            b"\x1b[?1003h\x1b[?1016h",
            b"\x1b[?1004h\x1b[?2004h",
            b"\x1b[?1007l",
            b"\x1b[?25l\x1b[5 q\x1b[?12h",
            b"\x1b[?1h\x1b=",
            b"\x1b[?7l\x1b[4h\x1b[20h",
            b"\x1b[?45h\x1b[?1045h\x1b[?42h\x1b(A",
            b"\x1b(0\x1b)0\x0e",
            b"\x1b[>1u\x1b[>5u",
            b"\x1b[=3u",
            b"\x1b[>4;2m",
            b"\x1b[1;31;44m\x1b[1\"q",
            b"\x1b]8;;https://example.com\x1b\\",
            b"\x1b]4;1;#123456\x1b\\\x1b]10;#fff\x1b\\\x1b]11;#000\x1b\\\x1b]12;#f00\x1b\\",
            b"\x1b[3g\x1b[1;4H\x1bH\x1b[2;3H",
            b"\x1b[8l\x1b[2 k\x1b[?2500h\x1b[?2501h",
            b"\x1b[?80h",
            // Killed in the middle of something.
            b"\x1b[?2026h",
            b"\x1b]8;;https://exa",
            b"\x1bP$q",
            b"\x1bPq#0;2",
            b"\x1b_Ga=T,f=100;AAAA",
            b"\x1b[12;",
            b"\x1bN",
        ];
        let text = b"one\r\ntwo\x1b[2;3H";
        for m in modes {
            same_as_fresh(&[&text[..], m].concat(), text);
        }
        let all: Vec<u8> = modes[..23].concat();
        same_as_fresh(&[&text[..], &all, b"\x1b[?6l\x1b[2;3H"].concat(), text);
    }

    #[test]
    fn the_alternate_screen_is_left_with_its_modes() {
        let text = b"one\r\ntwo\x1b[2;3H";
        let tui: &[u8] = b"\x1b[2;4r\x1b[?1003h\x1b[>7u\x1b[?25l\x1b[44m\x1b[5;5Hfull screen";
        for enter in ["\x1b[?1049h", "\x1b7\x1b[?47h", "\x1b7\x1b[?1047h"] {
            same_as_fresh(&[&text[..], enter.as_bytes(), tui].concat(), text);
        }
        // Its keyboard flags do not come back with the next alternate screen.
        let mut t = Terminal::new(20, 6, 100);
        t.feed(b"\x1b[?1049h\x1b[>7u");
        t.feed(SANE);
        t.feed(b"\x1b[?1049h");
        assert_eq!(t.modes().kitty_flags, 0);
    }

    #[test]
    fn text_below_the_cursor_is_kept() {
        let mut t = Terminal::new(20, 6, 100);
        t.feed(b"log\r\n> input\r\n----\r\nhints\x1b[2;8H");
        t.feed(SANE);
        let down = below_text(&t);
        assert_eq!(down, b"\x1b[2B");
        t.feed(&down);
        t.feed(b"\r\n$ ");
        assert_eq!(
            t.text(true, None).trim_end(),
            "log\n> input\n----\nhints\n$"
        );
        assert_eq!(below_text(&t), b"");
    }
}
