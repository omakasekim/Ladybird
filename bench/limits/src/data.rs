//! Terminal output to measure with, the same on every run.

use std::fmt::Write as _;

use base64::Engine as _;

/// The screen that [`tui`] draws on.
pub const COLS: u16 = 200;
pub const ROWS: u16 = 50;

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// Lines of random printable ASCII, 0 to 199 columns.
pub fn plain(lines: usize) -> Vec<u8> {
    let mut r = Rng(0x1111_2222_3333_4444);
    let mut out = Vec::new();
    for _ in 0..lines {
        for _ in 0..r.below(200) {
            out.push(0x20 + r.below(95) as u8);
        }
        out.extend_from_slice(b"\r\n");
    }
    out
}

/// What compilers, `ls` and log viewers print: words in 16, 256 and true colours.
pub fn colour(lines: usize) -> Vec<u8> {
    let mut r = Rng(0x2222_3333_4444_5555);
    let mut s = String::new();
    for _ in 0..lines {
        let mut col = 0;
        while col < 110 {
            let _ = match r.below(6) {
                0 => write!(
                    s,
                    "\x1b[38;2;{};{};{}m",
                    r.below(256),
                    r.below(256),
                    r.below(256)
                ),
                1 => write!(s, "\x1b[48;5;{}m", r.below(256)),
                2 => write!(s, "\x1b[38;5;{}m", r.below(256)),
                3 => write!(s, "\x1b[1;{}m", 31 + r.below(7)),
                4 => write!(s, "\x1b[{}m", 90 + r.below(8)),
                _ => write!(s, "\x1b[0m"),
            };
            let n = 2 + r.below(9);
            s.extend((0..n).map(|_| char::from(b'a' + r.below(26) as u8)));
            s.push(' ');
            col += n + 1;
        }
        s.push_str("\x1b[0m\r\n");
    }
    s.into_bytes()
}

/// Korean, Chinese, Japanese, emoji and combining marks between words.
pub fn unicode(lines: usize) -> Vec<u8> {
    const PARTS: [&str; 16] = [
        "hello ",
        "world",
        "한글터미널",
        " 가나다",
        "라마바사",
        "日本語",
        "速度測定",
        "漢字混在",
        " 🚀",
        " 🦀",
        " 👩‍💻",
        " 🇰🇷",
        "e\u{301}",
        "o\u{302}\u{323}",
        "0123456789",
        "→ ─│ ",
    ];
    let mut r = Rng(0x3333_4444_5555_6666);
    let mut s = String::new();
    for _ in 0..lines {
        for _ in 0..18 {
            s.push_str(PARTS[r.below(PARTS.len())]);
        }
        s.push_str("\r\n");
    }
    s.into_bytes()
}

/// Full redraws of a boxed screen with colours, as agents and editors do.
pub fn tui(frames: usize) -> Vec<u8> {
    let bar = "─".repeat(usize::from(COLS) - 2);
    let mut s = String::from("\x1b[?1049h");
    for f in 0..frames {
        let _ = write!(s, "\x1b[?2026h\x1b[1;1H\x1b[2K\x1b[38;5;75m┌{bar}┐\x1b[0m");
        for r in 2..ROWS {
            let n = f + usize::from(r);
            let _ = write!(
                s,
                "\x1b[{r};1H\x1b[2K\x1b[38;5;75m│\x1b[0m \x1b[38;2;{};180;210m[{n:05}]\x1b[0m \
                 reading crates/lb-term/src/lib.rs ... \x1b[1mok\x1b[22m ({}ms)\x1b[{r};{COLS}H\
                 \x1b[38;5;75m│\x1b[0m",
                30 + (n % 6) * 35,
                n * 13 % 97,
            );
        }
        let _ = write!(
            s,
            "\x1b[{ROWS};1H\x1b[2K\x1b[7m frame {f} \x1b[0m\x1b[?2026l"
        );
    }
    s.into_bytes()
}

/// Links, prompt marks and titles.
pub fn osc(lines: usize) -> Vec<u8> {
    let mut s = String::new();
    for i in 0..lines {
        if i % 20 == 0 {
            let _ = write!(
                s,
                "\x1b]133;D;0\x07\x1b]133;A\x07$ \x1b]133;B\x07make {i}\r\n\x1b]133;C\x07"
            );
            let _ = write!(s, "\x1b]2;make {i}\x07");
        }
        let _ = write!(
            s,
            "item {i:06}: \x1b]8;;https://example.com/mod_{i}.rs\x1b\\mod_{i}.rs\x1b]8;;\x1b\\  ok\r\n"
        );
    }
    s.into_bytes()
}

/// 256x256 pictures: kitty graphics in raw RGBA, and sixel.
pub fn images(n: usize) -> Vec<u8> {
    let mut r = Rng(0x4444_5555_6666_7777);
    let mut s = String::new();
    for i in 0..n {
        let px: Vec<u8> = (0..256 * 256 * 4).map(|_| r.below(256) as u8).collect();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&px);
        let mut parts = b64.as_bytes().chunks(4096).peekable();
        let mut head = format!("a=T,f=32,s=256,v=256,i={},q=2,", i + 1);
        while let Some(p) = parts.next() {
            let more = u8::from(parts.peek().is_some());
            let p = std::str::from_utf8(p).expect("base64");
            let _ = write!(s, "\x1b_G{head}m={more};{p}\x1b\\");
            head.clear();
        }
        s.push_str("\r\n\x1bPq\"1;1;256;252");
        for c in 0..8 {
            let _ = write!(s, "#{c};2;{};{};{}", c * 12, 100 - c * 12, c * 5);
        }
        for band in 0..42 {
            for c in 0..8 {
                let _ = write!(s, "#{c}");
                s.extend(
                    (0..64).map(|x| char::from(63 + ((x * 7 + band * 3 + c * 11) % 64) as u8)),
                );
                s.push_str("!96~!96@$");
            }
            s.push('-');
        }
        s.push_str("\x1b\\\r\n");
    }
    s.into_bytes()
}
