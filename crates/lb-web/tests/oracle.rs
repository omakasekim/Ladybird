//! lb-web's emulator against lb_term (alacritty_terminal), natively.
//!
//! 1. Direct: the same bytes into both; every viewport cell, the cursor and the history must match.
//! 2. Snapshot: lb_term's `snapshot()` (what `pane.attach` sends) replayed into a fresh WebTerm
//!    must rebuild the same screen and history.
#![cfg(not(target_arch = "wasm32"))]

use lb_term::{CellFlags, Color, Terminal};
use lb_web::WebTerm;
use lb_web::emu::{INDEXED, RGB, flags};

fn color(c: Color) -> u32 {
    match c {
        Color::Fg | Color::Bg => 0,
        Color::Indexed(i) => INDEXED | u32::from(i),
        Color::Rgb(r, g, b) => RGB | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b),
    }
}

fn want_flags(f: CellFlags) -> u32 {
    let map = [
        (CellFlags::BOLD, flags::BOLD),
        (CellFlags::DIM, flags::DIM),
        (CellFlags::ITALIC, flags::ITALIC),
        (CellFlags::UNDERLINE, flags::UNDERLINE),
        (CellFlags::DOUBLE_UNDERLINE, flags::DOUBLE_UNDERLINE),
        (CellFlags::UNDERCURL, flags::UNDERCURL),
        (CellFlags::DOTTED_UNDERLINE, flags::DOTTED_UNDERLINE),
        (CellFlags::DASHED_UNDERLINE, flags::DASHED_UNDERLINE),
        (CellFlags::INVERSE, flags::INVERSE),
        (CellFlags::HIDDEN, flags::HIDDEN),
        (CellFlags::STRIKEOUT, flags::STRIKE),
        (CellFlags::WIDE_CHAR, flags::WIDE),
        (CellFlags::WIDE_CHAR_SPACER, flags::SPACER),
        (CellFlags::LEADING_WIDE_CHAR_SPACER, flags::LEADING_SPACER),
    ];
    map.iter()
        .filter(|(a, _)| f.contains(*a))
        .fold(0u32, |acc, (_, b)| acc | u32::from(*b))
}

/// Compare the visible screens; `ctx` names the case in failures.
fn same_screen(t: &Terminal, w: &WebTerm, ctx: &str) -> Result<(), String> {
    let rows = t.rows() as usize;
    for r in 0..rows {
        let want = t.row_text(r).replace('\t', " ");
        let got = w.emu().row_text(r);
        if want != got {
            return Err(format!(
                "{ctx}: row {r} text\n want {want:?}\n  got {got:?}"
            ));
        }
        let cells = w.row(r as u16);
        for (c, cv) in t.row(r).enumerate() {
            let g = &cells[c * 4..c * 4 + 4];
            let mask = !u32::from(flags::EXTRA | flags::STRAY_WRAP);
            let wc = if cv.c == '\t' { ' ' } else { cv.c };
            let gc = char::from_u32(g[0]).map(|c| if c == '\t' { ' ' } else { c });
            let want = (Some(wc), color(cv.fg), color(cv.bg), want_flags(cv.flags));
            let got = (gc, g[1], g[2], g[3] & mask);
            if want != got {
                return Err(format!(
                    "{ctx}: cell {r},{c}\n want {want:x?}\n  got {got:x?}\n row {:?}",
                    t.row_text(r)
                ));
            }
        }
    }
    let tc = t.cursor();
    let wc = w.cursor();
    let want = (
        tc.row.map_or(-1, |r| r as i32),
        tc.col as i32,
        i32::from(tc.visible),
    );
    let got = (wc[0], wc[1], wc[3]);
    if tc.row.is_some() && want != got {
        return Err(format!("{ctx}: cursor want {want:?} got {got:?}"));
    }
    Ok(())
}

/// Screens plus every history line (scrolled into view page by page).
fn same_all(t: &mut Terminal, w: &mut WebTerm, ctx: &str) -> Result<(), String> {
    same_screen(t, w, ctx)?;
    let th = t.history_size();
    let wh = w.history_len() as usize;
    if th != wh {
        return Err(format!("{ctx}: history want {th} got {wh}"));
    }
    let rows = t.rows() as i32;
    let mut off = 0;
    while off < th as i32 {
        let step = rows.min(th as i32 - off);
        t.scroll(step);
        w.scroll(step);
        off += step;
        let r = same_screen(t, w, &format!("{ctx} (scrolled {off})"));
        if r.is_err() {
            t.scroll_to_bottom();
            w.scroll_to_bottom();
            return r;
        }
    }
    t.scroll_to_bottom();
    w.scroll_to_bottom();
    Ok(())
}

fn check(cols: u16, rows: u16, bytes: &[u8], ctx: &str) {
    if let Err(e) = try_check(cols, rows, bytes, ctx) {
        panic!("{e}");
    }
}

fn try_check(cols: u16, rows: u16, bytes: &[u8], ctx: &str) -> Result<(), String> {
    let mut t = Terminal::new(cols, rows, 2000);
    t.set_replies(false);
    let mut w = WebTerm::new(cols, rows, 2000);
    t.feed(bytes);
    w.feed(bytes);
    same_all(&mut t, &mut w, &format!("{ctx} [direct]"))?;
    // Compare with lb_term's own replay of the snapshot: what a GUI mirror shows (snapshot
    // fidelity itself is lb_term's business, tested there).
    let snap = t.snapshot();
    let mut t2 = Terminal::new(cols, rows, 2000);
    t2.set_replies(false);
    t2.feed(&snap);
    let mut w2 = WebTerm::new(cols, rows, 2000);
    w2.feed(&snap);
    same_all(&mut t2, &mut w2, &format!("{ctx} [snapshot]"))
        .map_err(|e| format!("{e}\nsnapshot: {:?}", String::from_utf8_lossy(&snap)))
}

#[test]
fn shell_output_with_colours_and_wraps() {
    let mut s = String::new();
    for i in 0..120 {
        s.push_str(&format!(
            "\x1b[1;32muser@host\x1b[0m:\x1b[34m~/p{i}\x1b[0m$ ls -la \x1b[38;5;208mfile{i}\x1b[0m \x1b[38;2;10;20;30;48;5;17mtrue\x1b[49m colour\r\n"
        ));
        if i % 7 == 0 {
            s.push_str(&"long line that wraps around the edge ".repeat(4));
            s.push_str("\r\n");
        }
    }
    s.push_str("\x1b[4mund\x1b[24m \x1b[3mit\x1b[23m \x1b[7mrev\x1b[27m \x1b[9mstr\x1b[29m \x1b[2mdim\x1b[22m$ ");
    check(80, 24, s.as_bytes(), "shell");
    check(33, 10, s.as_bytes(), "shell narrow");
}

#[test]
fn hangul_wide_and_combining() {
    let s = "안녕하세요 세계! 한국어 입력 테스트입니다. 가나다라마바사아자차카타파하\r\n\
             e\u{301}te\u{301} cafe\u{301} 🦀 crab 🇰🇷 flag\r\n\
             ab한\x1b[1;80H한\x1b[2;79H글자\r\n\
             中文字符測試中文字符測試中文字符測試中文字符測試中文字符測試中文字符測試中文字符測試\r\n";
    check(80, 12, s.as_bytes(), "hangul 80");
    check(11, 6, s.as_bytes(), "hangul 11");
    check(10, 6, s.as_bytes(), "hangul 10");
}

#[test]
fn full_screen_tui() {
    let mut s = String::from("before\r\nlines\r\n");
    s.push_str("\x1b[?1049h\x1b[H\x1b[2J\x1b[2;20r\x1b[?25l");
    for i in 0..40 {
        s.push_str(&format!("\x1b[20;1Hline {i} \x1b[K\n"));
    }
    s.push_str("\x1b[5;10Hab\x1b[2@X\x1b[3P\x1b[1;1H\x1bM\x1bM top\x1b[10;1H\x1b[3L\x1b[2M");
    s.push_str("\x1b[4h insert \x1b[4l\x1b[12;5H\x1b[1K\x1b[13;5H\x1b[2K\x1b[14;5H\x1b[5X");
    s.push_str("\x1b[r\x1b[24;1Hstatus \x1b[7m NORMAL \x1b[0m\x1b[?25h\x1b[3;3H");
    check(60, 24, s.as_bytes(), "tui alt");
    // Leave the alternate screen again: the primary must come back intact.
    let back = format!("{s}\x1b[?1049lafter\r\n");
    check(60, 24, back.as_bytes(), "tui back");
}

#[test]
fn tabs_origin_charsets_and_saves() {
    let s = "a\tb\tc\x1b[3g\x1b[1;5H\x1bH\x1b[1;20H\x1bH\r\n\tx\tY\tz\r\n\
             \x1b(0lqqqk\r\nx  x\r\nmqqqj\x1b(B ok\r\n\
             \x1b[5;10r\x1b[?6h\x1b[2;3Horg\x1b7\x1b[1;1Hzz\x1b8!\x1b[?6l\x1b[r\
             \x1b[10;1H\x1b[?7lno-wrap-line-that-is-longer-than-the-terminal-width-for-sure-yes\x1b[?7h\r\n\
             \x1b[20b\x1b[2J\x1b[Hafter clear\r\n";
    check(40, 12, s.as_bytes(), "tabs");
}

#[test]
fn erase_and_clear_modes() {
    let mut s = String::new();
    for i in 0..30 {
        s.push_str(&format!("{i:03} abcdefghijklmnopqrstuvwxyz\r\n"));
    }
    s.push_str("\x1b[5;5H\x1b[1J\x1b[8;8H\x1b[0J\x1b[41m\x1b[3;1H\x1b[K\x1b[0m\x1b[2;1H\x1b[3J");
    check(30, 10, s.as_bytes(), "erase");
    check(30, 10, b"one\r\ntwo\x1b[2;1H\x1b[1J", "erase above line 1");
    check(30, 10, b"x\x1b[44m\x1b[2J\x1b[0my", "bg clear");
}

/// Deterministic fuzz over a token set of common sequences.
/// Snapshots of states no output can rebuild start with a part only lb_term reads.
#[test]
fn exact_part_of_a_snapshot_is_ignored() {
    let bytes = b"one\r\n\x1b[1;1r\x1b[2;4HZZ";
    let mut t = Terminal::new(4, 2, 2000);
    t.feed(bytes);
    assert!(t.snapshot().starts_with(b"\x1b]7711;snap=1;"));
    check(4, 2, bytes, "exact part");
}

#[test]
fn fuzz_against_lb_term() {
    let tokens: &[&str] = &[
        "a",
        "hello ",
        "한",
        "글",
        "中",
        "é",
        "e\u{301}",
        "🦀",
        "\t",
        "\r",
        "\n",
        "\r\n",
        "\x08",
        "\x1b[A",
        "\x1b[B",
        "\x1b[C",
        "\x1b[3D",
        "\x1b[H",
        "\x1b[5;7H",
        "\x1b[K",
        "\x1b[1K",
        "\x1b[2K",
        "\x1b[J",
        "\x1b[1J",
        "\x1b[2@",
        "\x1b[P",
        "\x1b[3X",
        "\x1b[L",
        "\x1b[2M",
        "\x1b[S",
        "\x1b[T",
        "\x1bM",
        "\x1bD",
        "\x1bE",
        "\x1b7",
        "\x1b8",
        "\x1b[3;8r",
        "\x1b[r",
        "\x1b[1m",
        "\x1b[0m",
        "\x1b[31m",
        "\x1b[44m",
        "\x1b[7m",
        "\x1b[38;5;99m",
        "\x1b[4h",
        "\x1b[4l",
        "\x1b[?7l",
        "\x1b[?7h",
        "\x1b[?6h",
        "\x1b[?6l",
        "\x1b[G",
        "\x1b[20G",
        "\x1b[d",
        "\x1b[4d",
        "\x1b[Z",
        "\x1b[I",
        // Kitty images move the cursor (rows - 1 down, cols right), and images scroll.
        // 2x2 RGBA (16 bytes) at 8x16 cells: 1 x 1 cells unless c/r say otherwise.
        "\x1b_Ga=T,f=32,s=2,v=2,q=2;AAAAAAAAAAAAAAAAAAAAAA==\x1b\\",
        "\x1b_Ga=T,f=32,s=2,v=2,i=3,c=4,r=3,q=2;AAAAAAAAAAAAAAAAAAAAAA==\x1b\\",
        "\x1b_Ga=p,i=3,c=2,r=5\x1b\\",
        "\x1b_Ga=p,i=3,C=1,c=9,r=9\x1b\\",
        "\x1b_Ga=d,d=A\x1b\\",
        "\x1b_Ga=t,f=32,s=2,v=2,i=3,m=1;AAAAAAAA\x1b\\",
        "\x1b_Gm=0;AAAAAAAAAAAAAA==\x1b\\",
        "\x1b[?1016h",
        "\x1b[?1000h",
        "\x1b[2b",
        "\x1b(0q",
        "\x1b(B",
        "\x1b[?1049h",
        "\x1b[?1049l",
        "\x1b[?25l",
        "\x1b[?25h",
        "\x1bH",
        "\x1b[g",
        "\x1b[E",
        "\x1b[F",
        "abcdefghijklmnopqrstuvwxyz0123456789",
        // What lb-term/src/xterm.rs does as xterm does (docs/conformance.md).
        "\x1b#8",
        "\x1b[?5W",
        "\x1b[3g\x1b[?5W",
        "\x1b[3Z",
        "\x1b[99P",
        "\x1b[99@",
        "\x1b[99X",
        "\x1b[0P",
        "\x1b[3J",
        "\x1b[2J",
        "\x1b[?47h",
        "\x1b[?47l",
        "\x1b[?1047h",
        "\x1b[?1047l",
        "\x1b[?1048h",
        "\x1b[?1048l",
        "\x1b[21m",
        "\x1b[2A",
        "\x1b[3B",
        "\x1b[2E",
        "\x1b[2F",
        "\x1b[5`",
        "\x1b[3e",
        "\x1b[2a",
        "\x1b[s",
        "\x1b[u",
        "\x1b[3;1H\x1b[2L",
        "\x1b[?69h\x1b[3;7s",
        "\x1b[?69l",
        "\x1b[1\"q",
        "\x1b[\"q",
        "\x1bV",
        "\x1bW",
        "\x1b[?2J",
        "\x1b[2;2;3;5$z",
        "\x1b[1;1;3;4;1;2;6;1$v",
        "\x1b[2'}",
    ];
    let mut seed: u64 = 0x5eed_1ad7_b12d;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    // LB_WEB_FUZZ=<cases> for longer runs.
    let cases: u32 = std::env::var("LB_WEB_FUZZ")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    for case in 0..cases {
        let (cols, rows) = (5 + (next() % 40) as u16, 3 + (next() % 12) as u16);
        let mut picked: Vec<&str> = (0..(20 + next() % 300))
            .map(|_| tokens[(next() % tokens.len() as u64) as usize])
            .collect();
        let fails = |p: &[&str]| try_check(cols, rows, p.concat().as_bytes(), "").is_err();
        if !fails(&picked) {
            continue;
        }
        // Shrink to a small reproducer before reporting.
        let mut i = 0;
        while i < picked.len() {
            let mut shorter = picked.clone();
            shorter.remove(i);
            if fails(&shorter) {
                picked = shorter;
            } else {
                i += 1;
            }
        }
        let s = picked.concat();
        check(
            cols,
            rows,
            s.as_bytes(),
            &format!("fuzz {case} {cols}x{rows} {s:?}"),
        );
    }
}

/// Functions `vte` does not know, with a client that comes from a snapshot now and then: after any mix
/// of them it shows the same as lb_term, or knows that the snapshot did not say enough and asks for
/// another; and the snapshot shows the same.
#[test]
fn a_client_from_a_snapshot_shows_the_same() {
    let tokens: &[&str] = &[
        "abc",
        "hello world ",
        "#[x]|~",
        "\u{d55c}",
        "\r\n",
        "\n",
        "\x08\x08",
        "\t",
        "\x1b[H",
        "\x1b[4;6H",
        "\x1b[9D",
        "\x1b[3C",
        "\x1b[2A",
        "\x1b[3B",
        "\x1b[3e",
        "\x1b[2a",
        "\x1b[2J",
        "\x1b[K",
        "\x1b[1K",
        "\x1b[4X",
        "\x1b[2P",
        "\x1b[2@",
        "\x1b[L",
        "\x1b[M",
        "\x1b[2;5r",
        "\x1b[r",
        "\x1b[?6h",
        "\x1b[?6l",
        "\x1b7",
        "\x1b8",
        "\x1b[s",
        "\x1b[u",
        "\x1b[3;7s",
        "\x1b[1;99s",
        "\x1b[7;3s",
        "\x1b[?69h",
        "\x1b[?69l",
        "\x1b[?45h",
        "\x1b[?45l",
        "\x1b[?1045h",
        "\x1b[?42h",
        "\x1b[?42l",
        "\x1b(A",
        "\x1b(K",
        "\x1b)4",
        "\x1b(B",
        "\x0e",
        "\x0f",
        "\x1b*0\x1bn",
        "\x1bNq",
        "\x1b[1\"q",
        "\x1b[0\"q",
        "\x1bV",
        "\x1bW",
        "\x1b[?2J",
        "\x1b[?K",
        "\x1b[1;1;3;3$z",
        "\x1b[1;1;3;3${",
        "\x1b[65;2;2;4;4$x",
        "\x1b[1;1;2;2;1;3;3;1$v",
        "\x1b[2'}",
        "\x1b[2'~",
        "\x1b6",
        "\x1b9",
        "\x1b[?6;7;69s",
        "\x1b[?6;7;69r",
        "\x1b[!p",
        "\x1b[20h",
        "\x1b[20l",
        "\x1b[?1049h",
        "\x1b[?1049l",
        "\x1bc",
        "\x1b[1;31m",
        "\x1b[m",
    ];
    let mut seed: u64 = 0x7e57_0420;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let cases: u32 = std::env::var("LB_WEB_FUZZ")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(400);
    let (mut mirrored, mut attached) = (0, 0);
    for case in 0..cases {
        let (cols, rows) = (8 + (next() % 20) as u16, 4 + (next() % 6) as u16);
        let n = 1 + next() % 25;
        let picked: Vec<&str> = (0..n)
            .map(|_| tokens[(next() % tokens.len() as u64) as usize])
            .collect();
        let every = 2 + (next() % 12) as usize;
        let fails = |p: &[&str], mirrored: &mut u32, attached: &mut u32| -> Result<(), String> {
            let mut t = Terminal::new(cols, rows, 500);
            t.set_replies(false);
            let mut w = WebTerm::new(cols, rows, 500);
            for (i, tok) in p.iter().enumerate() {
                t.feed(tok.as_bytes());
                // Cut in the middle: the rest of a sequence comes with the next packet.
                let (a, b) = tok.as_bytes().split_at(tok.len() / 2);
                w.feed(a);
                w.feed(b);
                if w.gfx_resync() || i % every == every - 1 {
                    *attached += 1;
                    // What the client does; it goes on from the snapshot. So does the terminal it is
                    // compared with: snapshot fidelity itself is lb_term's business.
                    let snap = t.snapshot();
                    t = Terminal::new(cols, rows, 500);
                    t.set_replies(false);
                    t.feed(&snap);
                    w.reset();
                    w.feed(&snap);
                    w.gfx_resync();
                } else {
                    *mirrored += 1;
                }
                same_screen(&t, &w, &format!("after {i}: {:?}", &p[..=i]))?;
            }
            Ok(())
        };
        if fails(&picked, &mut mirrored, &mut attached).is_ok() {
            continue;
        }
        let mut p = picked;
        let mut i = 0;
        while i < p.len() {
            let mut shorter = p.clone();
            shorter.remove(i);
            if fails(&shorter, &mut 0, &mut 0).is_err() {
                p = shorter;
            } else {
                i += 1;
            }
        }
        panic!(
            "case {case} {cols}x{rows}: {}",
            fails(&p, &mut 0, &mut 0).unwrap_err()
        );
    }
    assert!(mirrored > 0 && attached > 0);
}

/// Tokens for [`drawn_here`], whatever modes are on.
const DRAWN: &[&str] = &[
    "abc",
    "hello world ",
    "#[x]|~",
    "\u{d55c}",
    "\u{d55c}\u{ae00}",
    "e\u{301}",
    "\u{301}",
    // Clusters: these become wide by a later char, some in the last column of a margin.
    "\u{2764}",
    "\u{fe0f}",
    "\u{1f468}\u{200d}\u{1f469}",
    "\u{1f1f0}\u{1f1f7}",
    "\r\n",
    "\n",
    "\r",
    "\x08",
    "\x08\x08",
    "\t",
    "\x1b[I",
    "\x1b[2Z",
    "\x1b[H",
    "\x1b[4;6H",
    "\x1b[3;99H",
    "\x1b[9D",
    "\x1b[3C",
    "\x1b[2A",
    "\x1b[3B",
    "\x1b[2E",
    "\x1b[F",
    "\x1b[3e",
    "\x1b[2a",
    "\x1b[9a",
    "\x1b[4G",
    "\x1b[2d",
    "\x1bM",
    "\x1bD",
    "\x1bE",
    "\x1b[2S",
    "\x1b[T",
    "\x1b[2J",
    "\x1b[J",
    "\x1b[1J",
    "\x1b[3J",
    "\x1b[K",
    "\x1b[1K",
    "\x1b[4X",
    "\x1b[2P",
    "\x1b[2@",
    "\x1b[2L",
    "\x1b[M",
    "\x1b[2;5r",
    "\x1b[r",
    "\x1b[?6h",
    "\x1b[?6l",
    "\x1b[4h",
    "\x1b[4l",
    "\x1b[?7l",
    "\x1b[?7h",
    "\x1b7",
    "\x1b8",
    "\x1b[s",
    "\x1b[u",
    "\x1b#8",
    "\x1b[3b",
    "\x1b(0q\x1b(B",
    "\x1b[1\"q",
    "\x1b[0\"q",
    "\x1b[2\"q",
    "\x1bV",
    "\x1bW",
    "\x1b[?2J",
    "\x1b[?J",
    "\x1b[?1J",
    "\x1b[?3J",
    "\x1b[?K",
    "\x1b[?1K",
    "\x1b[?2K",
    "\x1b[1;1;3;3$z",
    "\x1b[2;4$z",
    "\x1b[1;1;3;3${",
    "\x1b[${",
    "\x1b[65;2;2;4;4$x",
    "\x1b[113;1;3$x",
    "\x1b[233;3;1;3$x",
    "\x1b[1;1;2;2;1;3;3;1$v",
    "\x1b[2;2;9;9;1;1;1;1$v",
    "\x1b[1;1;3;6;1;2;3;1$v",
    "\x1b[2'}",
    "\x1b['~",
    "\x1b6",
    "\x1b9",
    // Not these functions, though they look like them.
    "\x1b[>1s",
    "\x1b[=2;5s",
    "\x1b[>4;2$z",
    "\x1b[1;1;3;3$'z",
    "\x1b[?1;1;3;3$z",
    "\x1b[?1049h",
    "\x1b[?1049l",
    "\x1b[?47h",
    "\x1b[?47l",
    "\x1b[?1048h",
    "\x1b[?1048l",
    "\x1bc",
    "\x1b[1;31m",
    "\x1b[44m",
    "\x1b[m",
    "\x1b_Ga=T,f=32,s=2,v=2,i=3,c=4,r=3,q=2;AAAAAAAAAAAAAAAAAAAAAA==\x1b\\",
    "\x1b[?2026h\x1b[1;1;2;3$zsync\r\n\x1b[K\x1b[?2026l",
];

/// The same screen, cursor and history as lb_term after every token, from the output alone:
/// never a snapshot.
fn drawn_here(name: &str, extra: &[&str], seed: u64) {
    let mut seed = seed;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let cases: u32 = std::env::var("LB_WEB_FUZZ")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(500);
    for case in 0..cases {
        let (cols, rows) = (6 + (next() % 22) as u16, 3 + (next() % 7) as u16);
        let n = 5 + next() % 60;
        let mut picked: Vec<&str> = (0..n)
            .map(|_| {
                // One in five is about the modes under test.
                let from = if next() % 5 == 0 { extra } else { DRAWN };
                from[(next() % from.len() as u64) as usize]
            })
            .collect();
        let cut = next() as usize;
        let run = |p: &[&str]| -> Result<(), String> {
            let mut t = Terminal::new(cols, rows, 500);
            t.set_replies(false);
            let mut w = WebTerm::new(cols, rows, 500);
            for (i, tok) in p.iter().enumerate() {
                t.feed(tok.as_bytes());
                let (a, b) = tok.as_bytes().split_at(cut % tok.len());
                w.feed(a);
                w.feed(b);
                let ctx = format!("after {i}: {:?}", &p[..=i]);
                if w.gfx_resync() {
                    return Err(format!("{ctx}: asked for a snapshot"));
                }
                same_screen(&t, &w, &ctx)?;
            }
            same_all(&mut t, &mut w, &format!("{p:?}"))
        };
        if run(&picked).is_ok() {
            continue;
        }
        let mut i = 0;
        while i < picked.len() {
            let mut shorter = picked.clone();
            shorter.remove(i);
            if run(&shorter).is_err() {
                picked = shorter;
            } else {
                i += 1;
            }
        }
        panic!("{name} {case} {cols}x{rows}: {}", run(&picked).unwrap_err());
    }
}

#[test]
fn margins_protection_and_rectangles_are_drawn_here() {
    let margins = [
        "\x1b[?69h",
        "\x1b[?69h\x1b[3;7s",
        "\x1b[?69h\x1b[2;5s",
        "\x1b[?69h\x1b[4s",
        "\x1b[1;4s",
        "\x1b[;99s",
        "\x1b[7;3s",
        "\x1b[?69l",
        "\x1b[?1045h",
        "\x1b[?1045l",
    ];
    drawn_here("margins", &margins, 0x0069_1ad7_b12d);
}

#[test]
fn reverse_wraparound_is_drawn_here() {
    let modes = [
        "\x1b[?45h",
        "\x1b[?45h",
        "\x1b[?45l",
        "\x1b[?1045h",
        "\x1b[?1045l",
        "a line longer than the screen is wide",
        "\x1b[30D",
    ];
    drawn_here("reverse wraparound", &modes, 0x0045_1ad7_b12d);
}

#[test]
fn sets_shifts_resets_and_saved_modes_are_drawn_here() {
    let extra = [
        "\x1b(A",
        "\x1b(K",
        "\x1b)4",
        "\x1b)0",
        "\x1b*%6",
        "\x1b+0",
        "\x1b+E",
        "\x1b(%%6",
        "\x1b(\"?",
        "\x1b(B",
        "\x1b[?42h",
        "\x1b[?42h",
        "\x1b[?42l",
        "\x0e",
        "\x0f",
        "\x1bn",
        "\x1bo",
        "\x1bN",
        "\x1bO",
        "\x1bN]",
        "\x1b[93;1;1;3;3$x",
        "\x1b[!p",
        "\x1b[20h",
        "\x1b[20l",
        "\x1b[?6;7;69;25s",
        "\x1b[?6;7;69;25r",
        "\x1b[?42;45;1045s",
        "\x1b[?42;45;1045r",
        "\x1b[?1048s",
        "\x1b[?1048r",
        "\x1b[?47;1049s",
        "\x1b[?47;1049r",
        "\x1b[?1047h",
        "\x1b[?1047l",
        "\x1b[?47h\x1b[2;3Hkept\x1b[?47l",
        "\x1b[?69h\x1b[3;7s",
        "\x1b[?45h",
        "\x1b[3g",
        "\x1bH",
        "\x1b[?5W",
    ];
    drawn_here("sets and resets", &extra, 0x0042_1ad7_b12d);
}

/// Mode 45 between margins: the cursor goes back only over rows that wrapped at one.
#[test]
fn reverse_wraparound_between_margins_is_drawn_here() {
    let extra = [
        "\x1b[?45h\x1b[?69h\x1b[2;5s",
        "\x1b[?45h\x1b[?69h\x1b[3;6s\x1b[2;3H",
        "\x1b[?45h",
        "a line longer than the margins are apart",
        "\x1b[30D",
        "\x1b[7D",
        "\x1b[2;2H",
        "\x1b[?69l",
    ];
    drawn_here("mode 45 between margins", &extra, 0x0145_1ad7_b12d);
}

/// CAN and SUB cancel a string: nothing of it is carried out (lb_term, xterm).
#[test]
fn cancelled_strings_do_nothing() {
    let strings = [
        "\x1b]0;evil",
        "\x1b]2;evil",
        "\x1b]4;1;#ff0000",
        "\x1b]11;rgb:ff/00/00",
        "\x1b]104;2",
        "\x1b]104",
        "\x1b]50;CursorShape=1",
        "\x1b]1337;File=inline=1:",
        "\x1bPq~~~",
        "\x1b_Ga=T,f=32,s=1,v=1;AAAAAA==",
    ];
    for s in strings {
        for end in ["\x18", "\x1a"] {
            let bytes = format!("\x1b]0;good\x07\x1b]4;2;#00ff00\x07ab{s}{end}cd\x1b[2b");
            for cut in 0..=bytes.len() {
                let mut t = Terminal::new(12, 3, 10);
                t.set_replies(false);
                t.feed(bytes.as_bytes());
                let mut w = WebTerm::new(12, 3, 10);
                let (a, b) = bytes.as_bytes().split_at(cut);
                w.feed(a);
                w.feed(b);
                let ctx = format!("{bytes:?} cut at {cut}");
                assert!(!w.gfx_resync(), "{ctx}");
                same_screen(&t, &w, &ctx).unwrap();
                assert_eq!((w.title().as_str(), t.title()), ("good", "good"), "{ctx}");
                assert_eq!(w.cursor()[2], 0, "{ctx}: cursor shape");
                assert_eq!(w.emu().row_text(0), "abcddd", "{ctx}");
                for i in [1, 2, 257] {
                    let want = t
                        .color_override(i)
                        .map(|[r, g, b]| (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b));
                    assert_eq!(w.emu().palette[i], want, "{ctx}: colour {i}");
                }
                assert!(w.gfx_visible().is_empty(), "{ctx}: image");
            }
        }
    }
}

/// The titles `CSI 22 t` saves are lb_term's, the icon's left out.
#[test]
fn saved_titles_match_lb_term() {
    let set = |n: usize| format!("\x1b]2;t{n}\x07\x1b[22;{}t", [0, 1, 2][n % 3]);
    let many: String = (0..150).map(set).collect();
    let back = "\x1b[23;1t\x1b[23;2t".repeat(10) + &"\x1b[23t".repeat(60);
    let mut t = Terminal::new(10, 2, 10);
    let mut w = WebTerm::new(10, 2, 10);
    let vim = "\x1b]0;sh\x07\x1b[22;2t\x1b[22;1t\x1b]0;vim\x07\x1b[23;2t\x1b[23;1t";
    for piece in [vim, &many, "\x1b[23;0t", &back, "\x1b[!p\x1b[23t"] {
        t.feed(piece.as_bytes());
        w.feed(piece.as_bytes());
        assert_eq!(w.title(), t.title(), "{piece:?}");
    }
}

/// What a snapshot cannot say: the client asks for a new one when a program makes use of it, and not
/// before.
#[test]
fn state_missing_from_a_snapshot_is_asked_for_when_it_counts() {
    // (what the program did before the client came, harmless output, what needs the rest)
    let cases = [
        ("\x1b[?7s\x1b[?7l", "x\r\n\x1b[?1001r", "\x1b[?7r"),
        (
            "\x1b[?47hkept\x1b[?47l",
            "x\r\n\x1b7\x1b8\x1b[?2004r",
            "\x1b[?47h",
        ),
        (
            "\x1b[?47hkept\x1b[?47l",
            "\x1b[?1049h\x1b[?1049l\x1b[?47h",
            "",
        ),
        (
            "\x1b[?45h\x1b[?69h\x1b[2;5sabcdef",
            "\x08\x1b[1;1Hz",
            "\x1b[2;2H\x08",
        ),
        (
            "\x1b[?1049h\x1b(K\x1b[?42h\x1b[2;2H\x1b7\x1b(B\x1b[?1049l",
            "\x1b[2;2H[]",
            "\x1b[?1049h\x1b8[",
        ),
    ];
    for (before, harmless, needs) in cases {
        let mut t = Terminal::new(12, 4, 50);
        t.set_replies(false);
        t.feed(before.as_bytes());
        let mut w = WebTerm::new(12, 4, 50);
        w.feed(&t.snapshot());
        w.gfx_resync();
        t.feed(harmless.as_bytes());
        w.feed(harmless.as_bytes());
        assert!(!w.gfx_resync(), "{before:?} {harmless:?}");
        same_screen(&t, &w, &format!("{before:?} {harmless:?}")).unwrap();
        if needs.is_empty() {
            continue;
        }
        t.feed(needs.as_bytes());
        w.feed(needs.as_bytes());
        assert!(w.gfx_resync(), "{before:?} {needs:?}");
        w.reset();
        w.feed(&t.snapshot());
        same_screen(&t, &w, &format!("{before:?} {needs:?}")).unwrap();
    }
}

/// On a slow link the newest lines come first. The client knows that there are more, until its history
/// is full or the program clears it.
#[test]
fn a_history_cut_short_is_known_to_be() {
    let line = |i: u32| format!("\x1b[3{}mline {i} 한글\x1b[0m\r\n", i % 8);
    let mut t = Terminal::new(16, 4, 200);
    t.set_replies(false);
    t.feed((0..150).map(line).collect::<String>().as_bytes());
    let load = |t: &mut Terminal, lines: usize| {
        let mut w = WebTerm::new(16, 4, 100);
        w.feed(&t.snapshot_last(lines));
        assert!(!w.gfx_resync());
        w
    };
    for (lines, has, lacks) in [
        (0, 0, true),
        (30, 30, true),
        (99, 99, true),
        (100, 100, false),
    ] {
        let w = load(&mut t, lines);
        assert_eq!((w.history_len(), w.lacks_older()), (has, lacks), "{lines}");
        same_screen(&t, &w, &format!("the last {lines} lines")).unwrap();
        for i in 0..has as usize {
            let (all, here) = (t.history_size(), w.emu().history_text(i).unwrap());
            t.scroll((has as usize - i) as i32);
            assert_eq!(t.row_text(0), here, "line {i} of {lines}, {all} in all");
            t.scroll_to_bottom();
        }
    }
    // More output fills it, with the lines that belong there.
    let mut w = load(&mut t, 30);
    for i in 150..220 {
        assert!(w.lacks_older(), "{i}");
        w.feed(line(i).as_bytes());
    }
    assert!(!w.lacks_older());
    // `clear`, `reset`, and a program with a screen of its own in between.
    for (then, lacks) in [
        ("\x1b[3J", false),
        ("\x1bc", false),
        ("\x1b[?1049h\x1b[2J\x1b[?1049l", true),
    ] {
        let mut w = load(&mut t, 30);
        w.feed(then.as_bytes());
        assert_eq!(w.lacks_older(), lacks, "{then:?}");
    }
    // The whole of it says nothing of the kind.
    let mut short = Terminal::new(16, 4, 200);
    short.feed(b"1\r\n2\r\n3\r\n4\r\n5\r\n6");
    for lines in [2, usize::MAX] {
        assert!(!load(&mut short, lines).lacks_older());
    }
    assert!(load(&mut short, 1).lacks_older());
}

/// A line that never scrolls away keeps the marks of its cells, however many it has had: a
/// spinner with combining marks, redrawn all day.
#[test]
fn marks_do_not_run_out_on_one_line() {
    let mut w = WebTerm::new(10, 2, 0);
    let mut out = String::from("o\u{308}");
    for _ in 0..70_000 {
        out.push_str("\x1b[1;3He\u{301}");
    }
    w.feed(out.as_bytes());
    assert_eq!(w.cell_text(0, 2), "e\u{301}");
    assert_eq!(w.cell_text(0, 0), "o\u{308}", "the other cells keep theirs");
}

/// An image in a synchronized update goes where the cursor is at that point of the stream.
#[test]
fn images_in_a_synchronized_update_are_in_order() {
    let mut w = WebTerm::new(20, 6, 0);
    w.feed(b"\x1b[?2026h\x1b[4;5H\x1b_Ga=T,f=32,s=2,v=2,q=2;AAAAAAAAAAAAAAAAAAAAAA==\x1b\\x");
    assert!(w.in_sync());
    w.feed(b"\x1b[?2026l");
    assert!(!w.in_sync());
    let at = w.gfx_visible();
    assert_eq!(at[2..4], [3, 4], "row and column");
    assert_eq!(w.cursor()[..2], [3, 6]);
}

/// XTSHIFTESCAPE (`CSI > Ps s`) is not DECSLRM.
#[test]
fn other_sequences_that_end_in_s_leave_the_margins() {
    let mut w = WebTerm::new(20, 4, 0);
    w.feed(b"\x1b[?69h\x1b[2;9H\x1b[>1sx");
    assert_eq!(w.cursor()[..2], [1, 9]);
}

/// A row whose last cell was printed again ends there: copying puts a line break after it.
#[test]
fn a_row_that_no_longer_wraps_is_copied_with_a_break() {
    let mut w = WebTerm::new(5, 3, 0);
    w.feed(b"abcdefg");
    assert_eq!(w.text(0, 0, 1, 5), "abcdefg");
    w.feed(b"\x1b[1;5HX");
    assert_eq!(w.text(0, 0, 1, 5), "abcdX\nfg");
    w.feed(b"\x1b[2;1Habcde\x1b[1;1Habcdefg\x1b#8");
    assert_eq!(w.text(0, 0, 1, 5), "EEEEE\nEEEEE");
}

/// Ordinary output never asks for a snapshot, whatever modes are on without effect.
#[test]
fn ordinary_output_asks_for_nothing() {
    let mut w = WebTerm::new(80, 24, 500);
    w.feed(b"\x1b[?69h\x1b[1;80s\x1b[?45h\x1b[?42h\x1b[1\"q\x1b(0qq\x1b(B");
    w.feed(b"\x1b[?2026h\x1b[31m# [ok] {x}\x1b[m\r\n\x1b[?2026l\x1b[K\x1b[2J\x1b[H12\x08\x1b[D");
    w.feed(b"\x1b]11;#112233\x07\x1b]4;1;rgb:aa/bb/cc\x1b\\\x1b]0;#1 title\x07");
    assert!(!w.gfx_resync());
    // Margins, protected cells, rectangles and columns are drawn here, in a synchronized
    // update too.
    w.feed(b"\x1b[?2026h\x1b[5;20sx\r\n\x1b[2S\x1b[1;1;3;3$z\x1b[?2J\x1b[2'}\x1bVa\x1bW\x1b[2J");
    w.feed(b"\x1b[?2026l\x08\x08\x08");
    w.feed(b"\x1b[?45l\x08\x08\x08\x1b[?69lx");
    // terminfo's rs2, a German keyboard, saved modes, 47, line feeds with a return.
    w.feed(
        b"\x1b[!p\x1b[?3;4l\x1b[4l\x1b>\x1b(K\x1b[?42h[]\x1bN{\x1bn}\x0f\x1b[?1001s\x1b[?1;2004s",
    );
    w.feed(b"\x1b[?47hx\x1b[?47l\x1b[?47h\x1b[?1001r\x1b[?1;2004r\x1b[20ha\nb\x1b[20l\x1bc");
    assert!(!w.gfx_resync());
    let many = format!("4;{}7;rgbi:0/0/1", "1;rgb:0/0/0;".repeat(20));
    for osc in ["11;rgbi:0/0.5/1", "4;1;#12345", "10;rgb:+1/2/3", &many] {
        w.feed(format!("\x1b]{osc}\x07").as_bytes());
        assert!(w.gfx_resync(), "{osc}");
    }
}

#[test]
fn damage_is_row_precise() {
    let mut w = WebTerm::new(20, 5, 100);
    let _ = w.damaged_rows();
    w.feed(b"\x1b[3;1Hx");
    let d = w.damaged_rows();
    // Row 2 has the new char; the cursor moved from row 0 to row 2.
    assert_eq!(d, vec![0, 2]);
    assert!(w.damaged_rows().is_empty());
    w.feed(b"\x1b[5;1H\n");
    assert_eq!(w.damaged_rows().len(), 5, "a scroll redraws everything");
}
