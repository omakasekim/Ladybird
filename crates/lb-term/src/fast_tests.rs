//! Differential test for the bulk-print fast path (`fast.rs`) and the forked parser (`vt/`).
//!
//! Every case feeds the same bytes, split at the same random chunk boundaries, into
//! (a) `lb_term::Terminal::feed` and (b) a second `Terminal` driven by the upstream
//! `vte::ansi::Processor` through the same handler (`Terminal::feed_upstream`: alacritty `Term`
//! plus the xterm fixes in `xterm.rs`, no fork, no fast path, no OSC pre-scan), then asserts
//! identical grids (every cell of screen and scrollback:
//! char, colours, flags, zero-width chars, underline colour, hyperlink), cursor and saved cursor
//! (position, template, charsets, pending wrap), modes, history size, damage, bell count and
//! sync-update state.

use std::collections::HashMap;

use alacritty_terminal::grid::{Cursor, Dimensions};
use alacritty_terminal::index::Line;
use alacritty_terminal::term::cell::{Cell, Hyperlink};
use alacritty_terminal::term::{Term, TermDamage};
use alacritty_terminal::vte::ansi::Processor;

use crate::{TermEvent, Terminal};

/// Reference: upstream vte driving the same handler (see the module doc). Inputs that reach a
/// sequence the fork dispatches differently ([`crate::fork_semantics`]) are only checked for
/// panics.
struct Reference {
    term: Terminal,
    parser: Processor,
    bells: usize,
}

impl Reference {
    fn new(cols: usize, rows: usize, scrollback: usize) -> Reference {
        let mut term = Terminal::new(cols as u16, rows as u16, scrollback);
        term.set_grapheme_clusters(false);
        Reference {
            term,
            parser: Processor::new(),
            bells: 0,
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        let mut out = Vec::new();
        self.term.feed_upstream(&mut self.parser, bytes, &mut out);
        self.bells += out.iter().filter(|e| matches!(e, TermEvent::Bell)).count();
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn range(&mut self, lo: usize, hi: usize) -> usize {
        lo + self.below(hi - lo + 1)
    }
    fn chance(&mut self, pct: usize) -> bool {
        self.below(100) < pct
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

const WORDS: &[&str] = &[
    "the",
    "quick",
    "brown",
    "fox",
    "error:",
    "src/main.rs:42:9",
    "warning",
    "0xdeadbeef",
    "   ",
    "{}",
    "[]",
    "~",
    "|",
    "a",
    "Z9",
];
const UTF8: &[&str] = &[
    "é",
    "ß",
    "ñ",
    "Ω",
    "ж",
    "€",
    "…",
    "中",
    "文",
    "字",
    "한",
    "국",
    "어",
    "ひ",
    "カ",
    "ー",
    "😀",
    "👍🏽",
    "🇰🇷",
    "🇺🇸",
    "👨\u{200d}👩\u{200d}👧",
    "❤\u{200d}🔥",
    "❤\u{fe0f}",
    "1\u{fe0f}\u{20e3}",
    "⚕",
    "\u{301}",
    "e\u{301}",
    "\u{200d}",
    "\u{fe0f}",
    "\u{fe0e}",
    "\u{3099}",
    "\u{a0}",
    "\u{ad}",
    "\u{200b}",
    "\u{2028}",
    "\u{ff21}",
    "\u{1f600}\u{fe0f}",
    "\u{1f3fd}",
    "\u{1f1f0}",
    "\u{1f1f7}",
    "\u{1f3f4}\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}",
    "\u{0378}",
    "\u{e000}",
    "\u{fffd}",
    "\u{10ffff}",
    "\u{85}",
    "\u{9b}",
    "\u{80}",
];
const RAW: &[&[u8]] = &[
    b"\xff",
    b"\xfe",
    b"\xc0\xaf",
    b"\x80",
    b"\xbf",
    b"\xe4\xb8",
    b"\xe4",
    b"\xf0\x9f\x98",
    b"\xed\xa0\x80",
    b"\xe0\x80\x80",
    b"\xf4\x90\x80\x80",
    b"\xc2",
    b"\x7f",
    b"\x00",
    b"\xc3\x28",
];
const C0S: &[&[u8]] = &[
    b"\r", b"\n", b"\r\n", b"\r\n", b"\t", b"\x08", b"\x07", b"\x0e", b"\x0f", b"\x0b", b"\x0c",
    b"\x1a", b"\x18", b"\x00", b"\x05",
];

fn sgr(rng: &mut Rng, out: &mut Vec<u8>) {
    let s = match rng.below(14) {
        0 => "\x1b[0m".to_owned(),
        1 => format!(
            "\x1b[{}m",
            rng.pick(&[1, 2, 3, 4, 5, 7, 8, 9, 21, 22, 23, 24, 27, 29])
        ),
        2 => format!("\x1b[{};{}m", rng.range(30, 37), rng.range(40, 47)),
        3 => format!("\x1b[38;5;{}m", rng.below(256)),
        4 => format!(
            "\x1b[48;2;{};{};{}m",
            rng.below(256),
            rng.below(256),
            rng.below(256)
        ),
        5 => format!(
            "\x1b[38:2::{}:{}:{}m",
            rng.below(256),
            rng.below(256),
            rng.below(256)
        ),
        6 => format!("\x1b[4:{}m", rng.below(6)),
        7 => format!("\x1b[58;5;{}m", rng.below(256)),
        8 => "\x1b[59m".to_owned(),
        9 => format!("\x1b[{}m", rng.range(90, 107)),
        10 => "\x1b[m".to_owned(),
        11 => "\x1b[39;49m".to_owned(),
        12 => format!("\x1b[1;{};{}m", rng.range(30, 37), rng.range(100, 107)),
        _ => format!(
            "\x1b[0;38;5;{};48;5;{};1;4m",
            rng.below(256),
            rng.below(256)
        ),
    };
    out.extend_from_slice(s.as_bytes());
}

fn text(rng: &mut Rng, out: &mut Vec<u8>, cols: usize) {
    match rng.below(6) {
        0 => {
            // A long printable run that wraps, sometimes exactly to the last column.
            let n = if rng.chance(30) {
                cols
            } else {
                rng.range(1, cols * 3)
            };
            for _ in 0..n {
                out.push(b'!' + rng.below(94) as u8);
            }
        }
        1 | 2 => {
            for _ in 0..rng.range(1, 8) {
                out.extend_from_slice(rng.pick(WORDS).as_bytes());
                out.push(b' ');
            }
        }
        3 => {
            for _ in 0..rng.range(1, 12) {
                out.extend_from_slice(rng.pick(UTF8).as_bytes());
            }
        }
        4 => {
            // Wide chars only (CJK, Hangul, Kana), odd and even counts.
            for _ in 0..rng.range(1, cols + 3) {
                let c = match rng.below(3) {
                    0 => char::from_u32(0xAC00 + rng.below(11172) as u32),
                    1 => char::from_u32(0x4E00 + rng.below(0x5200) as u32),
                    _ => char::from_u32(0x3041 + rng.below(0xBA) as u32),
                };
                let mut b = [0u8; 4];
                out.extend_from_slice(c.unwrap_or('x').encode_utf8(&mut b).as_bytes());
            }
        }
        _ => {
            out.extend_from_slice(rng.pick(WORDS).as_bytes());
            out.extend_from_slice(rng.pick(UTF8).as_bytes());
        }
    }
}

fn control(rng: &mut Rng, out: &mut Vec<u8>, cols: usize, rows: usize) {
    let s: String = match rng.below(43) {
        0 => format!("\x1b[{};{}H", rng.range(0, rows + 2), rng.range(0, cols + 2)),
        1 => format!("\x1b[{}G", cols.saturating_sub(rng.below(3))), // near the last column
        2 => format!("\x1b[{}A", rng.range(0, 3)),
        3 => format!("\x1b[{}B", rng.range(0, 3)),
        4 => format!("\x1b[{}C", rng.range(0, 5)),
        5 => format!("\x1b[{}D", rng.range(0, 5)),
        6 => "\x1b[4h".to_owned(), // insert mode
        7 => "\x1b[4l".to_owned(),
        8 => format!("\x1b[{};{}r", rng.range(1, rows), rng.range(1, rows + 1)),
        9 => "\x1b[r".to_owned(),
        10 => "\x1b[?6h".to_owned(), // origin mode
        11 => "\x1b[?6l".to_owned(),
        12 => "\x1b[?1049h".to_owned(),
        13 => "\x1b[?1049l".to_owned(),
        14 => format!("\x1b]8;id={};http://example.com/{}\x07", rng.below(3), rng.below(9)),
        15 => "\x1b]8;;\x1b\\".to_owned(),
        16 => "\x1b(0".to_owned(), // DEC line drawing in G0
        17 => "\x1b(B".to_owned(),
        18 => "\x1b)0".to_owned(), // ... in G1, used after SO
        19 => "\x1b[?7l".to_owned(), // autowrap off
        20 => "\x1b[?7h".to_owned(),
        21 => format!("\x1b[{}J", rng.below(4)),
        22 => format!("\x1b[{}K", rng.below(3)),
        23 => format!("\x1b[{}X", rng.range(0, 4)),
        24 => format!("\x1b[{}@", rng.range(0, 4)),
        25 => format!("\x1b[{}P", rng.range(0, 4)),
        26 => format!("\x1b[{}L", rng.range(0, 3)),
        27 => format!("\x1b[{}M", rng.range(0, 3)),
        28 => format!("\x1b[{}b", rng.range(0, 6)), // REP
        29 => rng.pick(&["\x1b7", "\x1b8", "\x1b[s", "\x1b[u"]).to_string(),
        30 => rng.pick(&["\x1bD", "\x1bM", "\x1bE", "\x1bH", "\x1b[3g", "\x1b[g"]).to_string(),
        31 => format!("\x1b[{}S", rng.range(0, 3)),
        32 => format!("\x1b[{}T", rng.range(0, 3)),
        33 => rng.pick(&["\x1b[?2026h", "\x1b[?2026l"]).to_string(),
        34 => rng.pick(&["\x1b]133;A\x07", "\x1b]133;B\x07", "\x1b]133;C\x07", "\x1b]133;D;0\x07"]).to_string(),
        35 => rng.pick(&["\x1b]0;title\x07", "\x1b]2;t\x1b\\", "\x1bP1$r\x1b\\", "\x1b_apc\x1b\\"]).to_string(),
        36 => rng.pick(&["\x1b#8", "\x1b[?1047h", "\x1b[?1047l", "\x1b[?47h", "\x1b[?47l"]).to_string(),
        37 => rng.pick(&["\x1b[20h", "\x1b[20l", "\x1b[?25l", "\x1b[?25h", "\x1b[>1u", "\x1b[<u"]).to_string(),
        38 => rng.pick(&["\x1bc", "\x1b[!p", "\x1b[ q", "\x1b[3 q", "\x1b[1;2;3;4;5;6;7;8;9;10;11;12;13;14;15;16;17;18;19;20;21;22;23;24;25;26;27;28;29;30;31;32;33;34m"]).to_string(),
        39 => {
            // CSI parameter edge cases for the parser's one-shot CSI path: 14..=18 params,
            // empty params, values past 65535, cursor sequences with omitted params.
            let n = rng.range(14, 18);
            let mut s = String::from("\x1b[");
            for k in 0..n {
                if k > 0 {
                    s.push(';');
                }
                match rng.below(4) {
                    0 => {}
                    1 => s.push_str(&rng.below(10).to_string()),
                    2 => s.push_str(&rng.range(65530, 99999).to_string()),
                    _ => s.push_str(&rng.below(300).to_string()),
                }
            }
            s.push(*rng.pick(&['m', 'H', 'r', 'X', '@', 'b', 'J']));
            s
        }
        40 => rng.pick(&["\x1b[;5H", "\x1b[;m", "\x1b[;;1m", "\x1b[99999C", "\x1b[0;0r", "\x1b[5;3;m", "\x1b[1\x08;2H", "\x1b[1\x7fm", "\x1b[2;3 q"]).to_string(),
        _ => rng.pick(&["\x1b[", "\x1b", "\x1b]8;;", "\x1b[38;5", "\x1b[?", "\u{9b}", "\x1b[1;"]).to_string(), // cut-off sequences
    };
    out.extend_from_slice(s.as_bytes());
}

fn gen_case(rng: &mut Rng, cols: usize, rows: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let tokens = rng.range(5, 160);
    for _ in 0..tokens {
        match rng.below(100) {
            0..=34 => text(rng, &mut out, cols),
            35..=49 => out.extend_from_slice(rng.pick(C0S)),
            50..=61 => sgr(rng, &mut out),
            62..=89 => control(rng, &mut out, cols, rows),
            90..=94 => out.extend_from_slice(rng.pick(RAW)),
            _ => {
                for _ in 0..rng.range(1, 24) {
                    out.push(rng.next() as u8);
                }
            }
        }
    }
    out
}

/// Split at random boundaries (including mid-UTF-8 and mid-escape).
fn chunks(rng: &mut Rng, data: &[u8]) -> Vec<std::ops::Range<usize>> {
    let mut v = Vec::new();
    let mut at = 0;
    while at < data.len() {
        let len = match rng.below(4) {
            0 => 1,
            1 => rng.range(1, 8),
            2 => rng.range(1, 64),
            _ => data.len() - at,
        };
        let end = (at + len).min(data.len());
        v.push(at..end);
        at = end;
    }
    v
}

fn damage_of<T>(term: &mut Term<T>) -> Option<Vec<(usize, usize, usize)>> {
    let d = match term.damage() {
        TermDamage::Full => None,
        TermDamage::Partial(it) => Some(it.map(|d| (d.line, d.left, d.right)).collect()),
    };
    term.reset_damage();
    d
}

/// alacritty names id-less OSC 8 links from a process-wide counter, so the two terminals get
/// different `N_alacritty` ids for the same link. Map them one-to-one instead of comparing.
#[derive(Default)]
struct Ids(HashMap<String, String>, HashMap<String, String>);

impl Ids {
    fn same_link(&mut self, a: Option<Hyperlink>, b: Option<Hyperlink>) -> bool {
        match (a, b) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                if a.uri() != b.uri() {
                    return false;
                }
                let (ia, ib) = (a.id().to_owned(), b.id().to_owned());
                if !ia.ends_with("_alacritty") || !ib.ends_with("_alacritty") {
                    return ia == ib;
                }
                let fwd = self
                    .0
                    .entry(ia.clone())
                    .or_insert_with(|| ib.clone())
                    .clone();
                let back = self.1.entry(ib.clone()).or_insert(ia.clone()).clone();
                fwd == ib && back == ia
            }
            _ => false,
        }
    }

    fn same_cell(&mut self, a: &Cell, b: &Cell) -> bool {
        a.c == b.c
            && a.fg == b.fg
            && a.bg == b.bg
            && a.flags == b.flags
            && a.zerowidth() == b.zerowidth()
            && a.underline_color() == b.underline_color()
            && self.same_link(a.hyperlink(), b.hyperlink())
    }

    fn same_cursor(&mut self, a: &Cursor<Cell>, b: &Cursor<Cell>) -> bool {
        a.point == b.point
            && a.input_needs_wrap == b.input_needs_wrap
            && a.charsets == b.charsets
            && self.same_cell(&a.template, &b.template)
    }
}

fn compare_terms(
    ta: &mut Term<crate::Listener>,
    tb: &mut Term<impl alacritty_terminal::event::EventListener>,
    sync_a: bool,
    sync_b: bool,
    bells_a: usize,
    bells_b: usize,
    ctx: &str,
) {
    let mut ids = Ids::default();
    assert_eq!(ta.mode(), tb.mode(), "{ctx}: modes");
    let (ga, gb) = (ta.grid(), tb.grid());
    assert_eq!(ga.history_size(), gb.history_size(), "{ctx}: history size");
    assert_eq!(
        ga.display_offset(),
        gb.display_offset(),
        "{ctx}: display offset"
    );
    assert!(
        ids.same_cursor(&ga.cursor, &gb.cursor),
        "{ctx}: cursor\n fast: {:?}\n  ref: {:?}",
        ga.cursor,
        gb.cursor
    );
    assert!(
        ids.same_cursor(&ga.saved_cursor, &gb.saved_cursor),
        "{ctx}: saved cursor\n fast: {:?}\n  ref: {:?}",
        ga.saved_cursor,
        gb.saved_cursor
    );
    let top = -(ga.history_size() as i32);
    for line in top..ga.screen_lines() as i32 {
        let (ra, rb) = (&ga[Line(line)][..], &gb[Line(line)][..]);
        assert_eq!(ra.len(), rb.len(), "{ctx}: line {line} length");
        if let Some(col) = (0..ra.len()).find(|&i| !ids.same_cell(&ra[i], &rb[i])) {
            panic!(
                "{ctx}: line {line} col {col} differs:\n fast: {:?}\n  ref: {:?}",
                ra[col], rb[col]
            );
        }
    }
    assert_eq!(damage_of(ta), damage_of(tb), "{ctx}: damage");
    assert_eq!(bells_a, bells_b, "{ctx}: bell count");
    assert_eq!(sync_a, sync_b, "{ctx}: sync update");
}

fn compare(a: &mut Terminal, b: &mut Reference, bells_a: usize, ctx: &str) {
    let bells_b = b.bells;
    let sync_a = a.in_sync_update();
    let sync_b = b.parser.sync_timeout().sync_timeout().is_some();
    compare_terms(
        &mut a.term,
        &mut b.term.term,
        sync_a,
        sync_b,
        bells_a,
        bells_b,
        ctx,
    );
}

/// Is a character or sequence in `data` cut off by the start of a synchronized update? The fork
/// finishes it there, as it does outside an update; upstream vte only once the update ends (when the
/// one before it ended in the same chunk). Until then the two screens differ.
fn cut_by_sync(data: &[u8]) -> bool {
    const BSU: &[u8] = b"\x1b[?2026h";
    data.windows(BSU.len())
        .enumerate()
        .filter(|(_, w)| *w == BSU)
        .any(|(at, _)| {
            let mut t = Terminal::new(10, 2, 0);
            t.feed(&data[..at]);
            let mut open = Vec::new();
            if t.in_sync_update() {
                t.flush_sync();
            }
            t.parser.unfinished(None, &mut open);
            !open.is_empty()
        })
}

/// `data` for vte, which carries out an OSC that CAN or SUB cancelled: those are blanked with NUL.
fn without_cancelled_strings(data: &[u8]) -> Vec<u8> {
    use alacritty_terminal::vte::{Parser, Perform};
    #[derive(Default)]
    struct Osc {
        ended: bool,
        cancelled: bool,
    }
    impl Perform for Osc {
        fn osc_dispatch(&mut self, _: &[&[u8]], _: bool) {
            self.ended = true;
        }
        fn execute(&mut self, byte: u8) {
            self.cancelled = self.ended && matches!(byte, 0x18 | 0x1a);
        }
    }
    let mut out = data.to_vec();
    let mut parser: Parser = Parser::new();
    let mut start = 0;
    for (i, b) in data.iter().enumerate() {
        let mut osc = Osc::default();
        parser.advance(&mut osc, &[*b]);
        if osc.cancelled {
            out[start..i].fill(0);
        }
        // The ESC of the last string or sequence that can have begun.
        if *b == 0x1b {
            start = i;
        }
    }
    out
}

fn run_case(
    seed: u64,
    case: usize,
    cols: usize,
    rows: usize,
    scrollback: usize,
    data: &[u8],
    rng: &mut Rng,
) -> bool {
    let mut a = Terminal::new(cols as u16, rows as u16, scrollback);
    // Keep the per-char grapheme path out of this test (see `differential_fast_path_graphemes_on`).
    a.set_grapheme_clusters(false);
    let for_vte = without_cancelled_strings(data);
    if crate::fork_semantics(&for_vte) {
        // The fork dispatches these differently from upstream vte on purpose: no panic only.
        for r in chunks(rng, data) {
            a.feed(&data[r]);
        }
        return false;
    }
    let mut b = Reference::new(cols, rows, scrollback);
    let mut bells = 0;
    let parts = chunks(rng, data);
    let check_at = rng.below(parts.len().max(1));
    let comparable =
        |a: &Terminal, upto: usize| !(a.in_sync_update() && cut_by_sync(&data[..upto]));
    for (i, r) in parts.iter().enumerate() {
        bells += a
            .feed(&data[r.clone()])
            .iter()
            .filter(|e| matches!(e, TermEvent::Bell))
            .count();
        b.feed(&for_vte[r.clone()]);
        if i == check_at && comparable(&a, r.end) {
            compare(
                &mut a,
                &mut b,
                bells,
                &format!(
                    "seed {seed:#x} case {case} after chunk {i} ({cols}x{rows}, sb {scrollback}), input {:?}",
                    String::from_utf8_lossy(&data[..r.end])
                ),
            );
        }
    }
    let ctx = format!(
        "seed {seed:#x} case {case} end ({cols}x{rows}, sb {scrollback}), input {:?}",
        String::from_utf8_lossy(data)
    );
    if comparable(&a, data.len()) {
        compare(&mut a, &mut b, bells, &ctx);
    }
    // Leave the alternate screen (if any) so the primary grid is compared too.
    let tail = b"\x1b[?2026l\x1b[?1049l\x1b[0mtail\r\n";
    bells += a
        .feed(tail)
        .iter()
        .filter(|e| matches!(e, TermEvent::Bell))
        .count();
    b.feed(tail);
    compare(&mut a, &mut b, bells, &ctx);
    true
}

#[test]
fn differential_fast_path_vs_alacritty() {
    let seed = 0xFA57_9A7E_2026_1337u64;
    let mut rng = Rng(seed);
    let cases = 6000;
    let mut compared = 0;
    for case in 0..cases {
        let (cols, rows) = if rng.chance(15) {
            (rng.range(60, 200), rng.range(10, 50))
        } else {
            (rng.range(2, 24), rng.range(1, 10))
        };
        let scrollback = *rng.pick(&[0, 1, 5, 20, 100]);
        let data = gen_case(&mut rng, cols, rows);
        compared += usize::from(run_case(
            seed, case, cols, rows, scrollback, &data, &mut rng,
        ));
    }
    // Inputs with fork-only sequences (LNM, DECSTR, SS2/SS3) are skipped; most must not be.
    assert!(
        compared * 10 >= cases * 8,
        "only {compared} of {cases} compared"
    );
}

/// Differential test with grapheme clustering enabled: compares the bulk-print fast path against
/// our own per-char slow path (`fast::DISABLE_FAST_PATH = true`).
#[test]
fn differential_fast_path_graphemes_on() {
    let seed = 0x6E4A_9B1E_2026_0005u64;
    let mut rng = Rng(seed);
    for case in 0..3000 {
        let (cols, rows) = if rng.chance(15) {
            (rng.range(60, 200), rng.range(10, 50))
        } else {
            (rng.range(2, 24), rng.range(1, 10))
        };
        let scrollback = *rng.pick(&[0, 1, 5, 20, 100]);
        let data = gen_case(&mut rng, cols, rows);
        let parts = chunks(&mut rng, &data);
        let check_at = rng.below(parts.len().max(1));
        let mut fast = Terminal::new(cols as u16, rows as u16, scrollback);
        let mut slow = Terminal::new(cols as u16, rows as u16, scrollback);
        let (mut bells_fast, mut bells_slow) = (0, 0);
        for (i, r) in parts.iter().enumerate() {
            let chunk = &data[r.clone()];
            bells_fast += fast
                .feed(chunk)
                .iter()
                .filter(|e| matches!(e, TermEvent::Bell))
                .count();
            crate::fast::DISABLE_FAST_PATH.set(true);
            let slow_events = slow.feed(chunk);
            crate::fast::DISABLE_FAST_PATH.set(false);
            bells_slow += slow_events
                .iter()
                .filter(|e| matches!(e, TermEvent::Bell))
                .count();
            if i == check_at {
                let (sf, ss) = (fast.in_sync_update(), slow.in_sync_update());
                compare_terms(
                    &mut fast.term,
                    &mut slow.term,
                    sf,
                    ss,
                    bells_fast,
                    bells_slow,
                    &format!(
                        "graphemes seed {seed:#x} case {case} chunk {i} ({cols}x{rows}, sb {scrollback})"
                    ),
                );
            }
        }
        let ctx = format!(
            "graphemes seed {seed:#x} case {case} end ({cols}x{rows}, sb {scrollback}), input {:?}",
            String::from_utf8_lossy(&data)
        );
        let (sf, ss) = (fast.in_sync_update(), slow.in_sync_update());
        compare_terms(
            &mut fast.term,
            &mut slow.term,
            sf,
            ss,
            bells_fast,
            bells_slow,
            &ctx,
        );
        let tail = b"\x1b[?2026l\x1b[?1049l\x1b[0mtail\r\n";
        bells_fast += fast
            .feed(tail)
            .iter()
            .filter(|e| matches!(e, TermEvent::Bell))
            .count();
        crate::fast::DISABLE_FAST_PATH.set(true);
        let slow_events = slow.feed(tail);
        crate::fast::DISABLE_FAST_PATH.set(false);
        bells_slow += slow_events
            .iter()
            .filter(|e| matches!(e, TermEvent::Bell))
            .count();
        let (sf, ss) = (fast.in_sync_update(), slow.in_sync_update());
        compare_terms(
            &mut fast.term,
            &mut slow.term,
            sf,
            ss,
            bells_fast,
            bells_slow,
            &ctx,
        );
    }
}

/// Long structured streams like the throughput corpus (lines of words, SGR and CJK) with a
/// full scrollback, in big and tiny chunks.
#[test]
fn differential_long_streams() {
    let seed = 0x5CA1_AB1E_0000_0001u64;
    let mut rng = Rng(seed);
    for case in 0..40 {
        let cols = rng.range(20, 160);
        let rows = rng.range(5, 40);
        let mut data = Vec::new();
        for _ in 0..rng.range(200, 600) {
            for _ in 0..rng.range(1, 20) {
                match rng.below(10) {
                    0 | 1 => sgr(&mut rng, &mut data),
                    2 => text(&mut rng, &mut data, cols),
                    3 if rng.chance(10) => control(&mut rng, &mut data, cols, rows),
                    _ => {
                        data.extend_from_slice(rng.pick(WORDS).as_bytes());
                        data.push(b' ');
                    }
                }
            }
            data.extend_from_slice(if rng.chance(90) {
                b"\x1b[0m\r\n"
            } else {
                b"\n"
            });
        }
        let _ = run_case(seed, case, cols, rows, 50, &data, &mut rng);
    }
}

#[test]
fn char_width_matches_unicode_width() {
    use unicode_width::UnicodeWidthChar;
    for u in (0xAC00..=0xD7A3)
        .chain(0x4E00..=0x9FFF)
        .chain(0x3041..=0x3096)
        .chain(0x30A1..=0x30FA)
    {
        let c = char::from_u32(u).unwrap_or('\0');
        assert_eq!(crate::fast::char_width(c), c.width(), "U+{u:04X}");
    }
}

#[test]
fn decode_matches_std() {
    // Every 1..=4 byte prefix built from interesting bytes: decode() must agree with std.
    let interesting: Vec<u8> = (0x80..=0xFFu8)
        .step_by(3)
        .chain([
            0x80, 0x8F, 0x90, 0x9F, 0xA0, 0xBF, 0xC0, 0xC1, 0xC2, 0xDF, 0xE0, 0xED, 0xEF, 0xF0,
            0xF4, 0xF5, 0x41,
        ])
        .collect();
    let mut buf = Vec::new();
    for &a in &interesting {
        for &b in &interesting {
            for &c in &interesting {
                for &d in &interesting {
                    buf.clear();
                    buf.extend_from_slice(&[a, b, c, d]);
                    if a < 0x80 {
                        continue;
                    }
                    for len in 1..=4 {
                        let s = &buf[..len];
                        let expect = match std::str::from_utf8(s) {
                            Ok(t) => t.chars().next(),
                            Err(e) if e.valid_up_to() > 0 => {
                                std::str::from_utf8(&s[..e.valid_up_to()])
                                    .ok()
                                    .and_then(|t| t.chars().next())
                            }
                            Err(_) => None,
                        };
                        let got = crate::fast::decode(s, 0);
                        assert_eq!(got.map(|g| g.0), expect, "{s:x?}");
                        if let Some((ch, n)) = got {
                            assert_eq!(n, ch.len_utf8());
                        }
                    }
                }
            }
        }
    }
}
