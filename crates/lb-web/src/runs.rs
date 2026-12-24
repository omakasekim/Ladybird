//! Runs of printable ASCII, printed a whole run at a time. `vte` hands over one char at a time,
//! which is most of the cost of plain output. The parser still gets everything else.
//!
//! Only its ground state prints, and `vte` does not say what state it is in. [`Runs`] knows: after
//! an escape sequence that it has seen from start to end, and until the next ESC. When in doubt
//! the parser gets the bytes, so a wrong "don't know" costs time and nothing else.

use vte::ansi::{Handler, Processor, Timeout};

use crate::emu::Emu;

pub struct Runs {
    /// The parser is in its ground state, with no char cut in half.
    ground: bool,
}

impl Default for Runs {
    /// For a new parser.
    fn default() -> Runs {
        Runs { ground: true }
    }
}

impl Runs {
    /// What `parser.advance(emu, bytes)` does.
    pub fn advance<T: Timeout>(&mut self, parser: &mut Processor<T>, emu: &mut Emu, bytes: &[u8]) {
        // `bytes[from..i]` waits for the parser.
        let (mut from, mut i) = (0, 0);
        while i < bytes.len() {
            if !self.ground {
                let Some(esc) = bytes[i..].iter().position(|b| *b == 0x1b) else {
                    break;
                };
                i += esc + 1;
                if let Some(n) = sequence(&bytes[i..]) {
                    i += n;
                    self.ground = true;
                }
                continue;
            }
            let n = count(&bytes[i..], |b| matches!(b, b' '..=b'~'));
            // The run's last char goes to the parser, which remembers it for REP.
            if n > 1 {
                if from < i {
                    parser.advance(emu, &bytes[from..i]);
                }
                emu.print_ascii(&bytes[i..i + n - 1]);
                from = i + n - 1;
            }
            i += n;
            match bytes.get(i) {
                None => break,
                Some(0x1b) => self.ground = false,
                Some(0x80..) => {
                    let n = count(&bytes[i..], |b| b >= 0x80);
                    // A char may be cut off here, or be none.
                    self.ground = std::str::from_utf8(&bytes[i..i + n]).is_ok();
                    i += n;
                }
                Some(_) => i += 1,
            }
        }
        if from < bytes.len() {
            parser.advance(emu, &bytes[from..]);
        }
    }
}

fn count(bytes: &[u8], is: impl Fn(u8) -> bool) -> usize {
    bytes.iter().take_while(|b| is(**b)).count()
}

/// Length of the escape sequence that starts after an ESC, if it is all there, has no control
/// characters in it and leaves the parser in its ground state.
fn sequence(b: &[u8]) -> Option<usize> {
    match *b.first()? {
        b'[' => {
            let n = 1 + count(&b[1..], |b| matches!(b, 0x20..=0x3f));
            matches!(b.get(n)?, 0x40..=0x7e).then_some(n + 1)
        }
        b']' => {
            let n = count(b, |b| !matches!(b, 0x07 | 0x18 | 0x1a | 0x1b));
            (*b.get(n)? == 0x07).then_some(n + 1)
        }
        // DCS, SOS, PM and APC strings end with an ESC.
        b'P' | b'X' | b'^' | b'_' => None,
        _ => {
            let n = count(b, |b| matches!(b, 0x20..=0x2f));
            matches!(b.get(n)?, 0x30..=0x7e).then_some(n + 1)
        }
    }
}

impl Emu {
    /// [`Handler::input`] for each byte, all of them printable ASCII.
    pub fn print_ascii(&mut self, mut run: &[u8]) {
        if !self.plain_printing() {
            for b in run {
                self.input(char::from(*b));
            }
            return;
        }
        while !run.is_empty() {
            let n = self.print_ascii_in_row(run);
            if n == 0 {
                self.input(char::from(run[0]));
            }
            run = &run[n.max(1)..];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_sequences() {
        for (s, n) in [
            ("[31mred", Some(4)),
            ("[m", Some(2)),
            ("[?1;2$p", Some(7)),
            ("[1\r2m", None),
            ("[38;5", None),
            ("]0;title\x07x", Some(9)),
            ("]0;title\x1b\\", None),
            ("(Bx", Some(2)),
            ("7x", Some(1)),
            ("\\x", Some(1)),
            ("Pq", None),
            ("_G", None),
            ("", None),
        ] {
            assert_eq!(sequence(s.as_bytes()), n, "{s:?}");
        }
    }

    /// The same pieces, straight to the parser and through [`Runs`]. (Not whole against cut: `vte`
    /// reads a cut C1 character or a damaged one differently.)
    #[test]
    fn runs_print_what_the_parser_prints() {
        const PARTS: [&[u8]; 44] = [
            b"hello world",
            b"a long line of text that wraps",
            b"x",
            b"  ",
            b"\r\n",
            b"\n",
            b"\r",
            b"\t",
            b"\x08",
            b"\x7f",
            b"\x0e",
            b"\x0f",
            b"\x18",
            "한글".as_bytes(),
            "é".as_bytes(),
            "e\u{301}".as_bytes(),
            "👩\u{200d}💻".as_bytes(),
            b"\xed\x95",
            b"\xff",
            b"\xc2\x9b",
            b"\x1b[31m",
            b"\x1b[0m",
            b"\x1b[48;5;9m",
            b"\x1b[3b",
            b"\x1b[4h",
            b"\x1b[4l",
            b"\x1b[?7l",
            b"\x1b[?7h",
            b"\x1b[2;5H",
            b"\x1b[9G",
            b"\x1b[K",
            b"\x1b[2P",
            b"\x1b[1\r2C",
            b"\x1b[?69h\x1b[3;8s",
            b"\x1b[?69l",
            b"\x1b(0",
            b"\x1b(B",
            b"\x1b)0",
            b"\x1b]0;title\x07",
            b"\x1b]0;ti\x1b\\",
            b"\x1bPqabc\x1b\\",
            b"\x1b_Gx\x1b\\",
            b"\x1b",
            b"\x1b[?1049h\x1b[?1049l",
        ];
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut below = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        for case in 0..4000 {
            let mut data = Vec::new();
            for _ in 0..below(40) {
                data.extend_from_slice(PARTS[below(PARTS.len())]);
            }
            let (cols, rows) = ([1, 2, 5, 12, 40][below(5)], [1, 2, 5][below(3)]);
            for piece in [data.len().max(1), 64, 7, 1] {
                let show = |runs: bool| {
                    let mut e = Emu::new(cols, rows, 30);
                    let mut parser = Processor::<crate::NoBuffer>::new();
                    let mut r = Runs::default();
                    for p in data.chunks(piece) {
                        if runs {
                            r.advance(&mut parser, &mut e, p);
                        } else {
                            parser.advance(&mut e, p);
                        }
                    }
                    let line = |l: &crate::emu::Line| (l.cells.clone(), l.extra.clone(), l.wrapped);
                    let lines: Vec<_> = (0..e.history_len())
                        .filter_map(|i| e.history_line(i))
                        .chain((0..e.rows()).filter_map(|r| e.screen_line(r)))
                        .map(line)
                        .collect();
                    (lines, e.cursor_anchor(), e.mode, e.title.clone())
                };
                assert!(
                    show(true) == show(false),
                    "case {case}, {cols}x{rows}, pieces of {piece}: {:?}",
                    String::from_utf8_lossy(&data)
                );
            }
        }
    }
}
