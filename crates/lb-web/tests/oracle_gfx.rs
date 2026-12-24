//! lb-web against lb_term for what the grid oracle (tests/oracle.rs) does not cover: mouse
//! reports (mode tracking plus encoding) and kitty image placements (where they land, the
//! cursor after them, scrolling, deletes, and the snapshot that carries every image).
#![cfg(not(target_arch = "wasm32"))]

use lb_term::Terminal;
use lb_term::input::{MouseAction, MouseButton, encode_alternate_scroll, encode_mouse_px};
use lb_web::WebTerm;

// ---------------------------------------------------------------- mouse

const BUTTONS: [(MouseButton, u8); 10] = [
    (MouseButton::Left, lb_web::mouse::LEFT),
    (MouseButton::Middle, lb_web::mouse::MIDDLE),
    (MouseButton::Right, lb_web::mouse::RIGHT),
    (MouseButton::None, lb_web::mouse::NONE),
    (MouseButton::WheelUp, lb_web::mouse::WHEEL_UP),
    (MouseButton::WheelDown, lb_web::mouse::WHEEL_DOWN),
    (MouseButton::WheelLeft, lb_web::mouse::WHEEL_LEFT),
    (MouseButton::WheelRight, lb_web::mouse::WHEEL_RIGHT),
    (MouseButton::Back, lb_web::mouse::BACK),
    (MouseButton::Forward, lb_web::mouse::FORWARD),
];
const ACTIONS: [(MouseAction, u8); 3] = [
    (MouseAction::Press, lb_web::mouse::PRESS),
    (MouseAction::Release, lb_web::mouse::RELEASE),
    (MouseAction::Move, lb_web::mouse::MOVE),
];

fn mouse_case(setup: &str) {
    let mut t = Terminal::new(250, 30, 100);
    t.set_replies(false);
    let mut w = WebTerm::new(250, 30, 100);
    t.feed(setup.as_bytes());
    w.feed(setup.as_bytes());
    let tm = t.modes();
    compare_mouse(&tm, w.modes(), setup);
    // What a re-attach sees: lb_term's snapshot replayed into a fresh client grid.
    let mut w2 = WebTerm::new(250, 30, 100);
    w2.feed(&t.snapshot());
    compare_mouse(&tm, w2.modes(), &format!("{setup:?} via snapshot"));
}

fn compare_mouse(tm: &lb_term::Modes, wm: u32, setup: &str) {
    let tm = *tm;
    for (tb, wb) in BUTTONS {
        for (ta, wa) in ACTIONS {
            for mods in 0u8..8 {
                let m = lb_term::input::Mods {
                    shift: mods & 1 != 0,
                    alt: mods & 2 != 0,
                    ctrl: mods & 4 != 0,
                    ..lb_term::input::Mods::NONE
                };
                for (col, row) in [(0usize, 0usize), (5, 7), (222, 3), (223, 3), (240, 29)] {
                    let px = (col as u32 * 9 + 4, row as u32 * 18 + 2);
                    let mut want = Vec::new();
                    let ok = encode_mouse_px(tb, ta, col, row, px, m, &tm, &mut want);
                    let mut got = Vec::new();
                    let ok2 = lb_web::mouse::encode(
                        wb, wa, col as u32, row as u32, px, mods, wm, &mut got,
                    );
                    assert_eq!(
                        (ok, String::from_utf8_lossy(&want)),
                        (ok2, String::from_utf8_lossy(&got)),
                        "setup {setup:?} {tb:?} {ta:?} mods {mods} at {col},{row}"
                    );
                }
            }
        }
    }
    for lines in [-3, -1, 1, 4] {
        let mut want = Vec::new();
        let ok = encode_alternate_scroll(lines, &tm, &mut want);
        let mut got = Vec::new();
        let ok2 = lb_web::mouse::alternate_scroll(lines, wm, &mut got);
        assert_eq!((ok, want), (ok2, got), "alt scroll {lines} after {setup:?}");
    }
}

#[test]
fn mouse_reports_match_lb_term_in_every_mode() {
    for setup in [
        "",
        "\x1b[?1000h",
        "\x1b[?1002h",
        "\x1b[?1003h",
        "\x1b[?1000h\x1b[?1006h",
        "\x1b[?1002h\x1b[?1006h",
        "\x1b[?1003h\x1b[?1006h",
        "\x1b[?1000h\x1b[?1016h",
        "\x1b[?1003h\x1b[?1006h\x1b[?1016h",
        "\x1b[?1003h\x1b[?1016h\x1b[?1006h",
        "\x1b[?1000h\x1b[?1016h\x1b[?1016l",
        "\x1b[?1002h\x1b[?1000l",
        "\x1b[?1003h\x1b[?1000h",
        "\x1b[?1000h\x1b[?1005h",
        "\x1b[?1016h\x1b[?1005h\x1b[?1000h",
        "\x1b[?1049h",
        "\x1b[?1049h\x1b[?1h",
        "\x1b[?1049h\x1b[?1007l",
        "\x1b[?1049h\x1b[?1000h",
        "\x1b[?1000h\x1b[?1006h\x1bc",
        "\x1b[?1000h\x1b[?1006h\x1b[?1005h",
        "\x1b[?1000h\x1b[?1005h\x1b[?1006h\x1b[?1005l",
        "\x1b[?1003h\x1b[?1006h\x1b[?1003;1006s\x1b[?1003;1006l\x1b[?1003;1006r",
        "\x1b[?1000;1016s\x1b[?1000h\x1b[?1016h\x1b[?1016r",
        "\x1b[?1000h\x1b[?1h\x1b[!p",
    ] {
        mouse_case(setup);
    }
}

// ---------------------------------------------------------------- images

/// A real PNG (stored deflate blocks, so no compressor is needed here).
fn png(w: u32, h: u32) -> Vec<u8> {
    fn crc(data: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for &b in data {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xedb8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc(&body).to_be_bytes());
    }
    let mut raw = Vec::new();
    for y in 0..h {
        raw.push(0);
        for x in 0..w {
            raw.extend_from_slice(&[(x * 9) as u8, (y * 7) as u8, 128, 255]);
        }
    }
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, b) in blocks.iter().enumerate() {
        z.push(u8::from(i + 1 == blocks.len()));
        z.extend_from_slice(&(b.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(b.len() as u16)).to_le_bytes());
        z.extend_from_slice(b);
    }
    let (mut a, mut bb) = (1u32, 0u32);
    for &x in &raw {
        a = (a + u32::from(x)) % 65521;
        bb = (bb + a) % 65521;
    }
    z.extend_from_slice(&((bb << 16) | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn b64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                s.push(A[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

fn kitty(keys: &str, payload: &[u8]) -> String {
    format!("\x1b_G{keys};{}\x1b\\", b64(payload))
}

/// Chunked like a real client: 4096 base64 characters per APC.
fn kitty_chunked(keys: &str, payload: &[u8]) -> String {
    let enc = b64(payload);
    let parts: Vec<&str> = enc
        .as_bytes()
        .chunks(4096)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect();
    let mut s = String::new();
    for (i, p) in parts.iter().enumerate() {
        let more = u8::from(i + 1 < parts.len());
        if i == 0 {
            s.push_str(&format!("\x1b_G{keys},m={more};{p}\x1b\\"));
        } else {
            s.push_str(&format!("\x1b_Gm={more};{p}\x1b\\"));
        }
    }
    s
}

type Seen = Vec<(u32, i64, u16, u16, u16, [u32; 4], (u16, u16), i32)>;

fn lb_placements(t: &Terminal) -> Seen {
    t.visible_images()
        .iter()
        .map(|v| {
            let p = v.placement;
            let (iw, ih) = (v.image.data.width, v.image.data.height);
            let [sx, sy, sw, sh] = p.src;
            let sw = if sw == 0 { iw.saturating_sub(sx) } else { sw };
            let sh = if sh == 0 { ih.saturating_sub(sy) } else { sh };
            (
                v.image.id,
                v.row,
                v.col,
                p.cols,
                p.rows,
                [sx, sy, sw, sh],
                p.offset,
                p.z,
            )
        })
        .collect()
}

fn web_placements(w: &WebTerm) -> Seen {
    w.gfx_visible()
        .chunks(13)
        .map(|c| {
            (
                c[0] as u32,
                i64::from(c[2]),
                c[3] as u16,
                c[4] as u16,
                c[5] as u16,
                [c[6] as u32, c[7] as u32, c[8] as u32, c[9] as u32],
                (c[10] as u16, c[11] as u16),
                c[12],
            )
        })
        .collect()
}

fn same(t: &mut Terminal, w: &mut WebTerm, ctx: &str) {
    for back in [0, 3, 10] {
        t.scroll(back);
        w.scroll(back);
        let rows = t.rows() as usize;
        for r in 0..rows {
            assert_eq!(
                w.emu().row_text(r),
                t.row_text(r).replace('\t', " "),
                "{ctx}: row {r} (scrolled {back})"
            );
        }
        let c = t.cursor();
        let wc = w.cursor();
        if let Some(row) = c.row {
            assert_eq!((wc[0], wc[1]), (row as i32, c.col as i32), "{ctx}: cursor");
        }
        assert_eq!(
            web_placements(w),
            lb_placements(t),
            "{ctx}: placements (scrolled {back})"
        );
        t.scroll_to_bottom();
        w.scroll_to_bottom();
    }
}

/// Feed `s` to both (cell size `px`), compare, then compare a snapshot replay.
fn gfx_case_n(cols: u16, rows: u16, px: (u16, u16), s: &str, ctx: &str, expect: Option<usize>) {
    let mut t = Terminal::new(cols, rows, 500);
    t.set_replies(false);
    t.set_cell_pixels(px.0, px.1);
    let mut w = WebTerm::new(cols, rows, 500);
    w.set_cell_px(px.0, px.1);
    // Odd chunk boundaries: strings split anywhere must still be found.
    for part in s.as_bytes().chunks(997) {
        t.feed(part);
        w.feed(part);
    }
    same(&mut t, &mut w, &format!("{ctx} [direct]"));
    assert!(!w.gfx_resync(), "{ctx}: kitty alone needs no resync");
    if let Some(n) = expect {
        assert_eq!(lb_placements(&t).len(), n, "{ctx}: placements on screen");
    }
    let snap = t.snapshot();
    let mut t2 = Terminal::new(cols, rows, 500);
    t2.set_replies(false);
    t2.set_cell_pixels(px.0, px.1);
    t2.feed(&snap);
    let mut w2 = WebTerm::new(cols, rows, 500);
    w2.set_cell_px(px.0, px.1);
    w2.feed(&snap);
    same(&mut t2, &mut w2, &format!("{ctx} [snapshot]"));
    same_pixels(&t, &mut w, &format!("{ctx} [direct]"));
    same_pixels(&t2, &mut w2, &format!("{ctx} [snapshot]"));
}

/// The frame each image shows: what lb-web hands the browser (decoded here as the browser
/// would) against lb_term's pixels. PNG and JPEG are left to the browser and not compared.
fn same_pixels(t: &Terminal, w: &mut WebTerm, ctx: &str) {
    let p = w.gfx_pending();
    for c in p.chunks(6) {
        let (id, fmt, iw, ih, z) = (c[0], c[2], c[3], c[4], c[5] != 0);
        let data = w.gfx_take(id);
        let Some(img) = t.graphics().image(id) else {
            continue; // evicted on one side only would show up as a placement mismatch
        };
        if fmt >= 100 {
            continue;
        }
        let raw = if z {
            miniz_oxide::inflate::decompress_to_vec_zlib(&data).expect("zlib")
        } else {
            data
        };
        let rgba: Vec<u8> = if fmt == 24 {
            raw.chunks(3)
                .flat_map(|p| [p[0], p[1], p[2], 255])
                .collect()
        } else {
            raw
        };
        assert_eq!(
            (iw, ih),
            (img.data.width, img.data.height),
            "{ctx}: image {id} size"
        );
        assert!(
            rgba[..] == img.data.rgba[..],
            "{ctx}: image {id} shows another frame"
        );
    }
}

fn gfx_case(cols: u16, rows: u16, px: (u16, u16), s: &str, ctx: &str) {
    gfx_case_n(cols, rows, px, s, ctx, None)
}

#[test]
fn kitty_placements_match_lb_term() {
    let p = png(25, 40);
    let rgba = vec![200u8; 16 * 16 * 4];
    let rgb = vec![90u8; 10 * 6 * 3];
    let big = png(300, 200);
    let mut s = String::from("before image\r\nab");
    s.push_str(&kitty("a=T,f=100,i=1", &p));
    s.push_str("after\r\n");
    s.push_str(&kitty("a=t,f=32,s=16,v=16,i=7", &rgba));
    s.push_str(&kitty("a=p,i=7,c=4,r=2", &[]));
    s.push('x');
    s.push_str(&kitty("a=p,i=7,p=3,C=1,x=2,y=3,w=5,h=6,X=3,Y=4,z=-2", &[]));
    s.push_str("y\r\n");
    s.push_str(&kitty("a=T,f=24,s=10,v=6,I=5", &rgb));
    s.push_str(&kitty("a=p,I=5,c=3", &[]));
    s.push_str(&kitty("a=p,I=5,r=2,C=1", &[]));
    s.push_str("\r\n");
    s.push_str(&kitty_chunked("a=T,f=100,i=9,q=2", &big));
    s.push_str("tail\r\n");
    gfx_case_n(40, 12, (10, 20), &s, "place", Some(4));
    gfx_case(13, 6, (8, 16), &s, "place narrow default cell");

    // Scrolling into history and out of it again.
    let mut sc = s.clone();
    for i in 0..30 {
        sc.push_str(&format!("line {i}\r\n"));
    }
    gfx_case(40, 12, (10, 20), &sc, "scrolled");
    let mut gone = s.clone();
    for i in 0..600 {
        gone.push_str(&format!("l{i}\r\n"));
    }
    gfx_case(40, 12, (10, 20), &gone, "evicted");

    // Deletes.
    for d in [
        "a=d",
        "a=d,d=A",
        "a=d,d=i,i=7",
        "a=d,d=I,i=7",
        "a=d,d=i,i=7,p=3",
        "a=d,d=n,I=5",
        "a=d,d=N,I=5",
        "a=d,d=c",
        "a=d,d=p,x=1,y=2",
        "a=d,d=q,x=5,y=4,z=-2",
        "a=d,d=x,x=3",
        "a=d,d=y,y=5",
        "a=d,d=z,z=-2",
        "a=d,d=r,x=1,y=8",
        "a=d,d=R,x=8",
    ] {
        let mut x = s.clone();
        x.push_str("\x1b[5;3H");
        x.push_str(&kitty(d, &[]));
        x.push_str(&kitty("a=p,i=7", &[]));
        gfx_case(40, 12, (10, 20), &x, d);
    }

    // ED 2 drops on-screen placements (after pushing the screen into history).
    gfx_case(40, 12, (10, 20), &format!("{s}\x1b[2J\x1b[Hclear"), "ed2");
    gfx_case(40, 12, (10, 20), &format!("{s}\x1b[3J\x1b[2J"), "ed3");
    // The alternate screen's images go with it.
    let alt = format!(
        "{s}\x1b[?1049h\x1b[3;3H{}alt\x1b[?1049lback{}",
        kitty("a=p,i=7", &[]),
        kitty("a=p,i=1,C=1", &[])
    );
    gfx_case(40, 12, (10, 20), &alt, "alt");
    let in_alt = format!(
        "{s}\x1b[?1049h\x1b[3;3H{}alt",
        kitty("a=p,i=7,c=2,r=2", &[])
    );
    gfx_case(40, 12, (10, 20), &in_alt, "in alt");
    // RIS.
    gfx_case(40, 12, (10, 20), &format!("{s}\x1bcafter"), "ris");
    // Placement ids replace; placement near the right edge clamps the cursor.
    let edge = format!(
        "\x1b[1;38H{}\x1b[3;1H{}{}",
        kitty("a=T,f=32,s=16,v=16,i=2,p=1", &rgba),
        kitty("a=p,i=2,p=1,c=5,r=1", &[]),
        kitty("a=p,i=2,p=2,c=1,r=9", &[])
    );
    gfx_case(40, 12, (10, 20), &edge, "edge");
}

#[test]
fn relative_placements_follow_their_parents() {
    let rgba = vec![200u8; 16 * 16 * 4];
    let small = vec![50u8; 8 * 8 * 4];
    let mut s = String::from("top\r\n\x1b[3;5H");
    s.push_str(&kitty("a=T,f=32,s=16,v=16,i=1,p=1", &rgba));
    s.push_str("after");
    s.push_str(&kitty("a=t,f=32,s=8,v=8,i=2", &small));
    // A child two cells right and one down, a grandchild left of it (clamped at column 0
    // further down), and one of image 1 itself under the parent.
    s.push_str(&kitty("a=p,i=2,p=5,P=1,Q=1,H=2,V=1", &[]));
    s.push_str(&kitty("a=p,i=2,p=6,P=2,Q=5,H=-9,V=3,z=3", &[]));
    s.push_str(&kitty("a=p,i=1,p=2,P=1,Q=1,V=2,c=1,r=1", &[]));
    s.push_str(" more");
    gfx_case_n(40, 12, (10, 20), &s, "relative", Some(4));
    // Bad parents: missing, itself, virtual, a cycle. lb_term refuses each.
    let mut bad = s.clone();
    bad.push_str(&kitty("a=p,i=2,p=7,P=9,Q=1", &[]));
    bad.push_str(&kitty("a=p,i=2,p=8,P=2,Q=8", &[]));
    bad.push_str(&kitty("a=p,i=1,p=9,U=1", &[]));
    bad.push_str(&kitty("a=p,i=2,p=10,P=1,Q=9", &[]));
    bad.push_str(&kitty("a=p,i=1,p=1,P=2,Q=6", &[]));
    gfx_case_n(40, 12, (10, 20), &bad, "relative bad", Some(4));
    // Scrolling moves the group; the parent's replacement moves its children.
    let mut moved = s.clone();
    for i in 0..5 {
        moved.push_str(&format!("\r\nline {i}"));
    }
    moved.push_str("\x1b[2;20H");
    moved.push_str(&kitty("a=p,i=1,p=1,C=1", &[]));
    gfx_case_n(40, 12, (10, 20), &moved, "relative moved", Some(4));
    // A chain deeper than eight is refused at the ninth.
    let mut deep = String::from("\x1b[2;2H");
    deep.push_str(&kitty("a=T,f=32,s=8,v=8,i=3,p=1,C=1", &small));
    for k in 2..12 {
        deep.push_str(&kitty(&format!("a=p,i=3,p={k},P=3,Q={},H=1", k - 1), &[]));
    }
    gfx_case_n(40, 12, (10, 20), &deep, "relative deep", Some(9));
    // The group goes with its parent: deletes, ED 2, scrolling out of history.
    for (ctx, tail) in [
        ("relative d=i", kitty("a=d,d=i,i=1,p=1", &[])),
        ("relative d=I", kitty("a=d,d=I,i=1", &[])),
        (
            "relative d=p",
            format!("{}x", kitty("a=d,d=p,x=5,y=3", &[])),
        ),
        ("relative ed2", "\x1b[2J".to_owned()),
        ("relative evicted", "\r\n".repeat(600)),
    ] {
        gfx_case(40, 12, (10, 20), &format!("{s}{tail}"), ctx);
    }
}

#[test]
fn animated_images_show_lb_terms_current_frame() {
    let px = |r: u8, g: u8, b: u8, a: u8| [r, g, b, a].repeat(4 * 4);
    let root = px(255, 0, 0, 255);
    let green = px(0, 255, 0, 128);
    let blue = [0u8, 0, 255].repeat(4 * 4);
    let mut s = String::from("anim ");
    s.push_str(&kitty("a=t,f=32,s=4,v=4,i=7", &root));
    s.push_str(&kitty("a=f,f=32,s=4,v=4,i=7,X=1,z=40", &green));
    s.push_str(&kitty("a=f,f=24,s=4,v=4,i=7", &blue));
    s.push_str(&kitty("a=p,i=7,c=2,r=1", &[]));
    s.push_str(" still root");
    gfx_case_n(40, 8, (10, 20), &s, "anim root", Some(1));
    for (ctx, c) in [
        ("anim frame 2", "a=a,i=7,c=2"),
        ("anim frame 3 running", "a=a,i=7,c=3,s=3,v=2"),
        ("anim frame 3 then 1", "a=a,i=7,c=3"),
        ("anim no such frame", "a=a,i=7,c=4"),
    ] {
        let mut x = s.clone();
        x.push_str(&kitty(c, &[]));
        if ctx.ends_with("then 1") {
            x.push_str(&kitty("a=a,i=7,c=1", &[]));
        }
        gfx_case_n(40, 8, (10, 20), &x, ctx, Some(1));
    }
    // By image number, and a frame shown on two placements.
    let mut n = String::new();
    n.push_str(&kitty("a=T,f=32,s=4,v=4,I=3", &root));
    n.push_str(&kitty("a=f,f=32,s=4,v=4,I=3,X=1", &green));
    n.push_str(&kitty("a=a,I=3,c=2", &[]));
    n.push_str("\r\n");
    n.push_str(&kitty("a=p,I=3", &[]));
    gfx_case_n(40, 8, (10, 20), &n, "anim by number", Some(2));
}

#[test]
fn frames_lb_web_cannot_mirror_ask_for_a_snapshot() {
    let root = vec![255u8; 4 * 4 * 4];
    let part = vec![9u8; 2 * 2 * 4];
    let base = kitty("a=T,f=32,s=4,v=4,i=7", &root);
    for (ctx, tail) in [
        ("blended frame", kitty("a=f,f=32,s=4,v=4,i=7", &root)),
        (
            "partial frame",
            kitty("a=f,f=32,s=2,v=2,i=7,x=1,y=1,X=1", &part),
        ),
        ("edit frame", kitty("a=f,f=32,s=4,v=4,i=7,r=1,X=1", &root)),
        ("compose", kitty("a=c,i=7,r=1,c=1,w=1,h=1,x=1", &[])),
    ] {
        let mut t = Terminal::new(30, 8, 100);
        t.set_replies(false);
        let mut w = WebTerm::new(30, 8, 100);
        let bytes = format!("{base}{tail}");
        t.feed(bytes.as_bytes());
        w.feed(bytes.as_bytes());
        assert!(w.gfx_resync(), "{ctx}: resync");
        // Until the image comes again, frame switches ask too.
        w.feed(kitty("a=a,i=7,c=1", &[]).as_bytes());
        assert!(w.gfx_resync(), "{ctx}: still out of step");
        let snap = t.snapshot();
        let mut t2 = Terminal::new(30, 8, 100);
        t2.set_replies(false);
        t2.feed(&snap);
        let mut w2 = WebTerm::new(30, 8, 100);
        w2.feed(&snap);
        assert!(!w2.gfx_resync(), "{ctx}: the snapshot is mirrored");
        same(&mut t2, &mut w2, ctx);
        same_pixels(&t2, &mut w2, ctx);
    }
    // The root frame went to the browser before the first frame came: one snapshot.
    let mut w = WebTerm::new(30, 8, 100);
    w.feed(base.as_bytes());
    let id = w.gfx_pending()[0];
    w.gfx_take(id);
    w.feed(kitty("a=f,f=32,s=4,v=4,i=7,X=1", &root).as_bytes());
    assert!(w.gfx_resync(), "root already taken");
}

#[test]
fn bad_kitty_commands_change_nothing_on_either_side() {
    let rgba = vec![1u8; 4 * 4 * 4];
    let p = png(4, 4);
    for (ctx, s) in [
        ("both i and I", kitty("a=T,f=32,s=4,v=4,i=1,I=2", &rgba)),
        ("bad key", kitty("a=T,f=32,s=4,v=4,c=abc", &rgba)),
        ("short raw", kitty("a=T,f=32,s=40,v=4", &rgba)),
        ("no size", kitty("a=T,f=32", &rgba)),
        ("too big", kitty("a=T,f=32,s=20000,v=1", &rgba)),
        ("bad base64", "\x1b_Ga=T,f=100;***\x1b\\".to_owned()),
        ("not png", kitty("a=T,f=100", b"GIF89a....")),
        ("unknown format", kitty("a=T,f=7,s=4,v=4", &rgba)),
        ("file medium", kitty("a=T,f=100,t=f", b"/tmp/x.png")),
        ("place unknown", kitty("a=p,i=99", &[])),
        (
            "src outside",
            format!(
                "{}{}",
                kitty("a=t,f=100,i=3", &p),
                kitty("a=p,i=3,x=9", &[])
            ),
        ),
        ("unknown action", kitty("a=Z,i=3", &[])),
        ("query", kitty("a=q,i=31,f=100", &p)),
        ("sos and pm", "\x1bX_Gnot\x1b\\\x1b^Gno\x1b\\".to_owned()),
    ] {
        gfx_case(30, 8, (10, 20), &format!("ab{s}cd\r\n"), ctx);
    }
}

/// An iTerm2 image; `keys` go before the data.
fn iterm(keys: &str, file: &[u8]) -> String {
    format!("\x1b]1337;File=inline=1;{keys}:{}\x07", b64(file))
}

const JPEG: &[u8] = include_bytes!("fixtures/two-halves.jpg");

/// The JPEG with an orientation: a quarter turn.
fn turned_jpeg() -> Vec<u8> {
    let exif = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
    let mut v = JPEG[..2].to_vec();
    v.extend_from_slice(&[0xff, 0xe1]);
    v.extend_from_slice(&(exif.len() as u16 + 2).to_be_bytes());
    v.extend_from_slice(exif);
    v.extend_from_slice(&JPEG[2..]);
    v
}

#[test]
fn sixel_images_are_drawn_here() {
    let red = "\x1bPq#0;2;100;0;0#0~~~~~~\x1b\\";
    let mut tall = String::from("\x1bP0;1;0q\"1;1;16;90#1;2;0;90;0#1");
    tall.push_str(&"!16~-".repeat(15));
    tall.push_str("\x1b\\");
    let hls = "\x1bP;0q#2;1;120;50;100!7N$#3@@-#200??~\r\n~\x1b\\";
    // The parser ends a DCS at a C1 ST too, even inside a char.
    let c1 = b"\x1bPq#1~~\x9c";
    let refused = [
        "\x1bP$q~~\x1b\\",
        "\x1bP1$1q~~\x1b\\",
        "\x1bP?q~~\x1b\\",
        "\x1bPq\"1;1;20000;5~\x1b\\",
        "\x1bPq\x1b\\",
        "\x1bPq???\x1b\\",
        "\x1bPq~~\x18",
        "\x1bPq~~",
    ];
    for (cols, rows, px) in [(30, 8, (10, 20)), (12, 4, (8, 16)), (40, 12, (9, 18))] {
        for s in [red, &tall, hls] {
            let ctx = format!("sixel {s:?} on {cols}x{rows}");
            let one = format!("pre {s}post\r\n");
            gfx_case(cols, rows, px, &one, &ctx);
            // At the bottom it scrolls, in a scroll region too; twice, then text over it.
            let more = format!("{}{s}{s}\x1b[2;3r\x1b[3;2H{s}x\x1b[r", "l\r\n".repeat(9));
            gfx_case(cols, rows, px, &more, &ctx);
            // DECSDM, the alternate screen, LNM, RIS.
            let modes = format!("ab{s}\x1b[?80hcd{s}ef\x1b[?80s\x1b[?80l{s}\x1b[?80r{s}gh");
            gfx_case(cols, rows, px, &modes, &ctx);
            let alt = format!("\x1b[20h{s}\x1b[?1049h\x1b[2;2H{s}in\n{s}");
            gfx_case(cols, rows, px, &alt, &ctx);
            gfx_case(cols, rows, px, &format!("{alt}\x1b[?1049lout"), &ctx);
            gfx_case(cols, rows, px, &format!("\x1b[?80h{s}\x1bc{s}x"), &ctx);
            // With a kitty image under it.
            let mixed = format!("{}\x1b[H{s}", kitty("a=T,f=100,i=4", &png(9, 9)));
            gfx_case(cols, rows, px, &mixed, &ctx);
        }
        for s in refused {
            gfx_case_n(cols, rows, px, &format!("ab{s}"), s, Some(0));
        }
    }
    let mut t = Terminal::new(20, 5, 10);
    let mut w = WebTerm::new(20, 5, 10);
    for part in [&b"ab"[..], c1, b"cd"] {
        t.feed(part);
        w.feed(part);
    }
    assert_eq!(lb_placements(&t).len(), 1);
    same(&mut t, &mut w, "C1 ST");
}

#[test]
fn iterm_images_are_drawn_here() {
    let p = png(25, 40);
    let turned = turned_jpeg();
    let mut parts = String::from("\x1b]1337;MultipartFile=inline=1;width=5\x07");
    for part in b64(&p).as_bytes().chunks(200) {
        let part = std::str::from_utf8(part).unwrap();
        parts.push_str(&format!("\x1b]1337;FilePart={part}\x1b\\"));
    }
    parts.push_str("\x1b]1337;FileEnd\x07");
    let cases = [
        iterm("size=1", &p),
        iterm("width=3;height=2", &p),
        iterm("width=3;height=2;preserveAspectRatio=0", &p),
        iterm("width=50%", &p),
        iterm("height=30px;name=YS5wbmc=", &p),
        iterm("width=auto;height=1", JPEG),
        iterm("", &turned),
        parts,
    ];
    for s in &cases {
        let ctx = &s[..s.len().min(70)];
        for (cols, rows) in [(30, 8), (9, 4)] {
            let one = format!("pre {s}post\r\n");
            gfx_case_n(cols, rows, (10, 20), &one, ctx, None);
            let more = format!("{}\x1b[4;5H{s}{s}x", "l\r\n".repeat(9));
            gfx_case(cols, rows, (10, 20), &more, ctx);
        }
    }
    // Refused by both: a download, no image, no data, no colon.
    for s in [
        format!("\x1b]1337;File=name=YQ==:{}\x07", b64(&p)),
        iterm("", b"no image"),
        iterm("size=999999999999", &p),
        "\x1b]1337;File=inline=1\x07".to_owned(),
        "\x1b]1337;FileEnd\x07".to_owned(),
        "\x1b]1337;SetMark\x07".to_owned(),
        iterm("", &p).replace('\x07', "\x18"),
    ] {
        gfx_case_n(
            30,
            8,
            (10, 20),
            &format!("ab{s}cd"),
            &s[..30.min(s.len())],
            Some(0),
        );
    }
}

/// The browser would turn a JPEG by its EXIF data and lb_term does not: it is sent without.
#[test]
fn a_jpeg_goes_to_the_browser_without_its_orientation() {
    for file in [JPEG.to_vec(), turned_jpeg()] {
        let mut w = WebTerm::new(20, 5, 10);
        w.feed(iterm("", &file).as_bytes());
        let p = w.gfx_pending();
        assert_eq!(p[2..], [101, 32, 16, 0]);
        assert!(w.gfx_take(p[0]) == JPEG);
    }
}

/// What the client leaves to the server, and the snapshot that then shows it.
#[test]
fn images_only_the_server_reads_ask_for_a_snapshot() {
    // A GIF of one red pixel, and a sixel image of 3000 x 3600 pixels.
    let gif = b"GIF89a\x01\0\x01\0\x80\0\0\xff\0\0\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";
    let huge = format!("\x1bPq#1!3000~{}\x1b\\", "-!3000~".repeat(599));
    for (ctx, s) in [("gif", iterm("", gif)), ("sixel", huge)] {
        let bytes = format!("pre {s}post\r\n");
        let mut t = Terminal::new(30, 8, 1000);
        t.set_replies(false);
        t.set_cell_pixels(10, 20);
        t.feed(bytes.as_bytes());
        let mut w = WebTerm::new(30, 8, 1000);
        w.set_cell_px(10, 20);
        w.feed(bytes.as_bytes());
        assert!(w.gfx_resync(), "{ctx}: resync requested");
        assert!(!w.gfx_resync(), "{ctx}: once");
        assert_eq!(
            t.graphics().placements().len(),
            1,
            "{ctx}: lb_term shows it"
        );
        // The re-attach: lb_term's snapshot into a fresh grid.
        let mut w2 = WebTerm::new(30, 8, 1000);
        w2.set_cell_px(10, 20);
        w2.feed(&t.snapshot());
        same(&mut t, &mut w2, ctx);
        assert_eq!(w2.gfx_pending().len(), 6, "{ctx}: one image to decode");
    }
}

/// A few bytes of sixel can ask for no end of work: it stops, and the server decides.
#[test]
fn hostile_sixel_images_do_not_stop_the_client() {
    let mut s = String::from("\x1bPq\"1;1;4000;6#1");
    s.push_str(&"!4000~$".repeat(100_000));
    s.push_str("\x1b\\ok");
    let mut w = WebTerm::new(30, 8, 100);
    let t0 = std::time::Instant::now();
    w.feed(s.as_bytes());
    assert!(w.gfx_resync());
    assert_eq!(w.emu().row_text(0), "ok");
    assert!(t0.elapsed().as_secs() < 20, "{:?}", t0.elapsed());
}

/// An image that comes after a snapshot is above the ones in it.
#[test]
fn a_new_image_is_above_those_of_a_snapshot() {
    let red = "\x1b[H\x1bPq#0;2;100;0;0#0~~~~~~\x1b\\";
    let mut t = Terminal::new(20, 5, 10);
    t.set_replies(false);
    // The first ones are gone by then.
    t.feed(format!("{red}{red}\x1b[2J{red}").as_bytes());
    let mut w = WebTerm::new(20, 5, 10);
    w.feed(&t.snapshot());
    let before = web_placements(&w)[0].0;
    t.feed(red.as_bytes());
    w.feed(red.as_bytes());
    assert_eq!(web_placements(&w), lb_placements(&t));
    assert_eq!(web_placements(&w)[0].0, before, "drawn first");
}

#[test]
fn pending_images_hand_their_bytes_over_once() {
    let rgba: Vec<u8> = (0..4 * 3 * 4).map(|i| i as u8).collect();
    let mut w = WebTerm::new(20, 5, 10);
    w.feed(kitty("a=T,f=32,s=4,v=3,i=4", &rgba).as_bytes());
    assert_eq!(w.gfx_pending(), vec![4, 1, 32, 4, 3, 0]);
    assert_eq!(w.gfx_take(4), rgba);
    assert!(w.gfx_take(4).is_empty());
    let v = w.gfx_visible();
    assert_eq!(&v[..6], &[4, 1, 0, 0, 1, 1]);
}
