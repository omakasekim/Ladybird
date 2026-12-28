//! The fuzz targets. See the crate docs for the oracle each one checks.

use crate::Bytes;
use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::Line;
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::vte::ansi::Processor;
use lb_term::alacritty_terminal;

// ---------- lb_proto ----------

/// Unix-socket frames and binary data payloads: decode a stream of frames, re-encode each and
/// check it round-trips; never panics, never accepts a frame above `MAX_FRAME`.
pub fn proto_frame(data: &[u8]) {
    use lb_proto::frame::*;
    let mut off = 0;
    while off < data.len() {
        match decode_frame(&data[off..]) {
            Ok(Some((kind, payload, used))) => {
                assert!(kind == FRAME_JSON || kind == FRAME_BINARY);
                assert!(payload.len() <= MAX_FRAME);
                assert_eq!(used, payload.len() + 5);
                let mut re = Vec::new();
                encode_frame(kind, payload, &mut re);
                assert_eq!(&re[..], &data[off..off + used]);
                if let Some((k, pane, bytes)) = decode_data(payload) {
                    let mut d = Vec::new();
                    encode_data(k, pane, bytes, &mut d);
                    assert_eq!(d, payload);
                } else {
                    assert!(payload.len() < 5);
                }
                if kind == FRAME_JSON {
                    proto_json(payload);
                }
                off += used;
            }
            Ok(None) => break,
            Err(_) => break,
        }
    }
}

#[derive(serde::Deserialize)]
struct Peek<'a> {
    #[allow(dead_code)]
    id: u64,
    #[serde(borrow)]
    method: std::borrow::Cow<'a, str>,
    #[serde(borrow, default)]
    params: Option<&'a serde_json::value::RawValue>,
}

#[derive(serde::Deserialize)]
struct InputB64<'a> {
    #[serde(borrow)]
    #[allow(dead_code)]
    target: std::borrow::Cow<'a, str>,
    #[serde(borrow)]
    data_b64: &'a str,
}

/// JSON control messages exactly as the server's `handle_text` reads them: the borrowed
/// `pane.input` fast path, then the generic `Request`, then a response/event round trip.
pub fn proto_json(data: &[u8]) {
    if let Ok(peek) = serde_json::from_slice::<Peek>(data)
        && peek.method == "pane.input"
        && let Some(raw) = peek.params
        && let Ok(inp) = serde_json::from_str::<InputB64>(raw.get())
    {
        // The server streams this straight to base64 decoding in aligned pieces.
        assert!(inp.data_b64.len() <= data.len());
    }
    if let Ok(req) = serde_json::from_slice::<lb_proto::Request>(data) {
        let s = serde_json::to_string(&req).unwrap_or_default();
        let back: lb_proto::Request = match serde_json::from_str(&s) {
            Ok(r) => r,
            Err(e) => panic!("request does not round-trip: {e}: {s}"),
        };
        assert_eq!(back.id, req.id);
        assert_eq!(back.method, req.method);
        // Target strings go through the pane-number parser used for binary frames.
        if let Some(t) = req.params.get("target").and_then(|v| v.as_str()) {
            let _ = lb_proto::model::pane_number(t);
        }
    }
    let _ = serde_json::from_slice::<lb_proto::StateSnapshot>(data);
}

// ---------- lb_term (fork + fast path) vs upstream vte ----------

fn same_cell(a: &Cell, b: &Cell) -> bool {
    a.c == b.c
        && a.fg == b.fg
        && a.bg == b.bg
        && a.flags == b.flags
        && a.zerowidth() == b.zerowidth()
        && a.underline_color() == b.underline_color()
        && a.hyperlink().map(|h| h.uri().to_owned()) == b.hyperlink().map(|h| h.uri().to_owned())
}

fn compare_grids(ga: &Grid<Cell>, gb: &Grid<Cell>, ctx: &str) {
    assert_eq!(ga.history_size(), gb.history_size(), "{ctx}: history size");
    assert_eq!(ga.cursor.point, gb.cursor.point, "{ctx}: cursor");
    assert_eq!(
        ga.cursor.input_needs_wrap, gb.cursor.input_needs_wrap,
        "{ctx}: pending wrap"
    );
    assert!(
        same_cell(&ga.cursor.template, &gb.cursor.template),
        "{ctx}: cursor template"
    );
    assert_eq!(
        ga.saved_cursor.point, gb.saved_cursor.point,
        "{ctx}: saved cursor"
    );
    let top = -(ga.history_size() as i32);
    for line in top..ga.screen_lines() as i32 {
        let (ra, rb) = (&ga[Line(line)][..], &gb[Line(line)][..]);
        assert_eq!(ra.len(), rb.len(), "{ctx}: line {line} length");
        if let Some(col) = (0..ra.len()).find(|&i| !same_cell(&ra[i], &rb[i])) {
            panic!(
                "{ctx}: line {line} col {col} differs:\n  lb: {:?}\n ref: {:?}",
                ra[col], rb[col]
            );
        }
    }
}

/// lb_term deliberately differs from stock alacritty in two places, so inputs that reach them
/// are only checked for panics: graphics (sixel and other DCS, kitty APC, iTerm2 OSC 1337, the
/// kitty placeholder U+10EEEE) and emoji grapheme clusters (ZWJ, VS15/16, skin-tone modifiers,
/// regional indicators, tags, keycaps), which lb_term keeps in one cell.
fn differential_ok(input: &[u8]) -> bool {
    // Any DCS as upstream vte sees it (also after junk such as `ESC <byte> P`). It has no hook
    // for APC: the same bytes with `_` as `P` tell where one starts.
    struct Dcs(bool);
    impl alacritty_terminal::vte::Perform for Dcs {
        fn hook(&mut self, _: &alacritty_terminal::vte::Params, _: &[u8], _: bool, _: char) {
            self.0 = true;
        }
    }
    let mut dcs = Dcs(false);
    alacritty_terminal::vte::Parser::new().advance(&mut dcs, input);
    let apc: Vec<u8> = input
        .iter()
        .map(|&b| if b == b'_' { b'P' } else { b })
        .collect();
    alacritty_terminal::vte::Parser::new().advance(&mut dcs, &apc);
    if dcs.0 {
        return false;
    }
    // Sequences the forked parser dispatches differently from upstream vte on purpose (xterm
    // conformance: LNM, DECSTR, SS2/SS3, LS2/LS3).
    if lb_term::fork_semantics(input) {
        return false;
    }
    let has = |n: &[u8]| input.windows(n.len()).any(|w| w == n);
    if has(b"\x1bP")
        || has(b"\x1b_")
        || has(b"]1337")
        || has("\u{90}".as_bytes())
        || has("\u{9f}".as_bytes())
    {
        return false;
    }
    !String::from_utf8_lossy(input).chars().any(|c| {
        matches!(c as u32,
            0x200D | 0xFE0E | 0xFE0F | 0x20E3 | 0x1F3FB..=0x1F3FF | 0x1F1E6..=0x1F1FF
            | 0xE0020..=0xE007F | 0x10EEEE)
    })
}

/// Size and chunking from the first bytes, then the rest is PTY output. lb_term::Terminal
/// (forked vte + bulk-print fast path + OSC pre-scan) must leave exactly the grid, cursor and
/// modes that upstream vte leaves when it drives the same handler (`Terminal::feed_upstream`:
/// alacritty plus lb_term's xterm conformance fixes).
pub fn term_feed(data: &[u8]) {
    let mut r = Bytes::new(data);
    let cols = 2 + usize::from(r.u8() % 40);
    let rows = 1 + usize::from(r.u8() % 12);
    let scrollback = [0usize, 1, 5, 50][usize::from(r.u8() % 4)];
    let chunk = 1 + usize::from(r.u8());
    let input = r.rest();

    let mut a = lb_term::Terminal::new(cols as u16, rows as u16, scrollback);
    if !differential_ok(input) {
        // Deliberate differences from stock alacritty (images, emoji clusters): no-panic only.
        let mut events = Vec::new();
        for part in input.chunks(chunk) {
            a.feed_into(part, &mut events);
            events.clear();
        }
        let _ = a.snapshot();
        return;
    }
    let mut rb = lb_term::Terminal::new(cols as u16, rows as u16, scrollback);
    let mut parser: Processor = Processor::new();
    let mut events = Vec::new();
    for part in input.chunks(chunk) {
        events.clear();
        a.feed_into(part, &mut events);
        rb.feed_upstream(&mut parser, part, &mut events);
    }
    let b = rb.term();
    let ctx = format!("{cols}x{rows} sb {scrollback} chunk {chunk}");
    assert_eq!(a.term().mode(), b.mode(), "{ctx}: modes");
    assert_eq!(
        a.in_sync_update(),
        parser.sync_timeout().sync_timeout().is_some(),
        "{ctx}: sync update"
    );
    if !(a.in_sync_update() && lb_term::cut_by_sync(input)) {
        compare_grids(a.term().grid(), b.grid(), &ctx);
    }
    // Leave sync mode and the alternate screen so the primary grid is compared too.
    let tail = b"\x1b[?2026l\x1b[?1049l\x1b[0mtail\r\n";
    a.feed_into(tail, &mut events);
    rb.feed_upstream(&mut parser, tail, &mut events);
    let b = rb.term();
    assert_eq!(a.term().mode(), b.mode(), "{ctx}: modes after tail");
    compare_grids(a.term().grid(), b.grid(), &format!("{ctx} after tail"));
}

/// A snapshot read as one (`feed_snapshot`) gives exactly the terminal it was taken of: every
/// cell of both screens and the scrollback, cursors, modes, stacks, unfinished input, and the
/// same again after more output. Fed as plain output, as other terminals do, it shows the same
/// text, but for line breaks where a soft wrap cannot be recreated. `snapshot()` changes
/// nothing in the source.
pub fn snapshot(data: &[u8]) {
    let mut r = Bytes::new(data);
    let cols = 2 + r.u8() % 40;
    let rows = 1 + r.u8() % 12;
    let scrollback = [0usize, 3, 50][usize::from(r.u8() % 3)];
    let input = r.rest();
    let new = || lb_term::Terminal::new(cols.into(), rows.into(), scrollback);
    let ctx = format!("{cols}x{rows} sb {scrollback}");

    let mut a = new();
    a.feed(input);
    let (text, title) = (a.text(true, None), a.title().to_owned());
    let snap = a.snapshot();
    // Taking it changes nothing: neither here nor, below, against the copy.
    assert!(a.snapshot() == snap, "{ctx}: a second snapshot differs");
    let mut b = new();
    b.feed_snapshot(&snap);
    if let Some(d) = a.difference(&mut b, false) {
        panic!("{ctx}: differs after replay: {d}");
    }
    // (Several images come in order of their last use, which placing them again changes.)
    assert!(
        a.graphics().images().count() > 1 || b.snapshot() == snap,
        "{ctx}: another snapshot after replay"
    );

    // More output completes whatever was cut short.
    for t in [&mut a, &mut b] {
        t.forget_stale_repeat();
        t.feed(input);
    }
    if let Some(d) = a.difference(&mut b, false) {
        panic!("{ctx}: differs after more output: {d}");
    }

    let mut plain = new();
    plain.feed(&snap);
    let exact = snap.starts_with(b"\x1b]7711;snap=");
    // On a one-row screen a tab mark in the last cell of a soft-wrapped row is dropped to keep
    // the wrap (snapshot.rs `tab_mark`).
    let squeeze = |s: String| -> String {
        s.chars()
            .filter(|&c| c != ' ' && !(exact && (c == '\n' || c == '\t')))
            .collect()
    };
    assert_eq!(
        squeeze(plain.text(true, None)),
        squeeze(text),
        "{ctx}: text as plain output"
    );
    assert_eq!(plain.title(), title, "title as plain output");
}

// ---------- keyboard encoder ----------

/// Every key, modifier, action and mode combination (kitty flags 0..31, modifyOtherKeys 0..2):
/// never panics, output is bounded, and nothing but the key's own text can leak unescaped.
pub fn kitty_keys(data: &[u8]) {
    use lb_term::input::*;
    let mut r = Bytes::new(data);
    while !r.is_empty() {
        let k = r.u8();
        let key = match k % 34 {
            0 => Key::Char(char::from_u32(r.u32() % 0x11_0000).unwrap_or('a')),
            1 => Key::Enter,
            2 => Key::Tab,
            3 => Key::Backspace,
            4 => Key::Escape,
            5 => Key::Space,
            6 => Key::Up,
            7 => Key::Down,
            8 => Key::Left,
            9 => Key::Right,
            10 => Key::Home,
            11 => Key::End,
            12 => Key::PageUp,
            13 => Key::PageDown,
            14 => Key::Insert,
            15 => Key::Delete,
            16 => Key::F(r.u8()),
            17 => Key::Keypad(char::from(r.u8())),
            18 => Key::KeypadEnter,
            19 => Key::CapsLock,
            20 => Key::ScrollLock,
            21 => Key::NumLock,
            22 => Key::PrintScreen,
            23 => Key::Pause,
            24 => Key::Menu,
            25 => Key::LeftShift,
            26 => Key::LeftControl,
            27 => Key::LeftAlt,
            28 => Key::LeftSuper,
            29 => Key::RightShift,
            30 => Key::RightControl,
            31 => Key::RightAlt,
            32 => Key::RightSuper,
            _ => Key::Char(char::from(r.u8())),
        };
        let m = r.u8();
        let mods = Mods {
            shift: m & 1 != 0,
            alt: m & 2 != 0,
            ctrl: m & 4 != 0,
            super_: m & 8 != 0,
            caps_lock: m & 16 != 0,
            num_lock: m & 32 != 0,
        };
        let action = match r.u8() % 3 {
            0 => KeyAction::Press,
            1 => KeyAction::Repeat,
            _ => KeyAction::Release,
        };
        let tlen = usize::from(r.u8() % 8);
        let text_bytes = r.take(tlen);
        let text_owned = String::from_utf8_lossy(text_bytes).into_owned();
        let text = (r.bool()).then_some(text_owned.as_str());
        let shifted = r
            .bool()
            .then(|| char::from_u32(r.u32() % 0x11_0000))
            .flatten();
        let base_layout = r
            .bool()
            .then(|| char::from_u32(r.u32() % 0x11_0000))
            .flatten();
        let f = r.u8();
        let modes = lb_term::Modes {
            app_cursor: f & 1 != 0,
            app_keypad: f & 2 != 0,
            kitty_flags: r.u8() % 32,
            modify_other_keys: r.u8() % 3,
            ..Default::default()
        };
        let ev = KeyEvent {
            key,
            mods,
            action,
            text,
            shifted,
            base_layout,
        };
        let mut out = Vec::new();
        let _ = encode_key(&ev, &modes, &mut out);
        assert!(
            out.len() <= 128 + 8 * text_owned.len(),
            "unbounded key output {} for {ev:?} {modes:?}",
            out.len()
        );
        // Paste and focus encoders on the same modes.
        let mut p = Vec::new();
        let pm = lb_term::Modes {
            bracketed_paste: f & 4 != 0,
            ..modes
        };
        encode_paste(text_bytes, &pm, &mut p);
        if pm.bracketed_paste {
            let inner = &p[6..p.len() - 6];
            assert!(
                !inner.windows(6).any(|w| w == b"\x1b[201~"),
                "paste end marker leaked: {p:?}"
            );
        }
        let _ = encode_focus(f & 8 != 0, &pm, &mut p);
    }
}

// ---------- link detection ----------

pub fn links(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let found = lb_term::links::find_links(&text);
    let mut last = 0;
    for l in &found {
        assert!(
            l.range.start >= last,
            "links overlap or unsorted: {found:?}"
        );
        assert!(l.range.start < l.range.end, "empty link: {found:?}");
        assert!(l.range.end <= text.len());
        assert!(text.is_char_boundary(l.range.start) && text.is_char_boundary(l.range.end));
        let cr = lb_term::links::char_range(&text, &l.range);
        assert!(cr.start <= cr.end && cr.end <= text.chars().count());
        last = l.range.end;
    }
}

// ---------- Lua config ----------

/// The fuzz input as `init.lua`, behind a prelude that removes everything that touches the
/// machine (the real config is trusted user code; fuzzing must not run `os.execute`).
pub fn lua_config(data: &[u8]) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let src = String::from_utf8_lossy(data);
    if src.contains("\\27Lua") || data.starts_with(b"\x1bLua") {
        return; // binary chunks are refused by mlua anyway
    }
    // Loops only exercise the 5 s watchdog (covered by lb-config's own tests); skip them so a
    // fuzz run stays fast.
    if ["while", "repeat", "goto", "for"]
        .iter()
        .any(|k| src.contains(k))
    {
        return;
    }
    let dir = std::env::temp_dir().join(format!(
        "lbfuzz-lua-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let prelude = "os=nil io=nil require=nil dofile=nil loadfile=nil package=nil \
                   collectgarbage=nil string.rep=nil debug=nil\n";
    let _ = std::fs::write(dir.join("init.lua"), format!("{prelude}{src}"));
    let (cfg, _err) = lb_config::Config::load(&dir);
    let _ = cfg.to_result();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------- uploads ----------

/// Sanitised upload names are a single safe component, bounded, and stable.
pub fn upload_name(data: &[u8]) {
    let name = String::from_utf8_lossy(data);
    let s = lb_server::upload::sanitize_name(&name);
    assert!(!s.is_empty() && s != "." && s != "..", "{name:?} -> {s:?}");
    assert!(!s.contains(['/', '\\', '\0']), "{name:?} -> {s:?}");
    assert!(!s.chars().any(char::is_control), "{name:?} -> {s:?}");
    assert!(!s.starts_with(['.', ' ']), "hidden or blank-led name {s:?}");
    assert!(s.len() <= 120, "{name:?} -> {} bytes", s.len());
    let p = std::path::Path::new("/up").join(&s);
    assert_eq!(
        p.parent(),
        Some(std::path::Path::new("/up")),
        "{s:?} escapes"
    );
    assert_eq!(lb_server::upload::sanitize_name(&s), s, "not idempotent");
}

// ---------- HTTP head ----------

pub fn http_head(data: &[u8]) {
    use lb_server::net::*;
    let data = &data[..data.len().min(MAX_HEAD + 64)];
    if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n")
        && let Some(h) = parse_head(data, end)
    {
        assert!(!h.path.contains('?'));
        let _ = h.header("host");
        let loop_ok = host_allowed(h.header("host"), true);
        if loop_ok && let Some(host) = h.header("host") {
            // An allowed Host on a loopback listener names loopback, never a domain.
            let lower = host.to_ascii_lowercase();
            assert!(
                lower.starts_with("localhost")
                    || lower.starts_with('[')
                    || lower.as_bytes().first().is_some_and(u8::is_ascii_digit),
                "suspicious allowed host {host:?}"
            );
        }
        // A name for the proxy list is stored as browsers write it: parsing it again changes
        // nothing, and it never names this machine.
        if let Some(Ok(name)) = h.header("host").map(lb_server::hosts::parse) {
            assert_eq!(lb_server::hosts::parse(&name).as_deref(), Ok(name.as_str()));
            assert!(!host_allowed(Some(&name), true), "loopback {name:?}");
        }
        let o = h.header("origin");
        assert!(origin_allowed(o, "") == o.is_none(), "origin {o:?}");
        let _ = token_ok(&h.query, "0123456789abcdef");
    }
}

// ---------- graphics (graphics2) ----------

fn b64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for k in 0..4 {
            if k <= c.len() {
                s.push(A[((n >> (18 - 6 * k)) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

/// Kitty animation (`a=f`/`a=a`/`a=c`), relative placements (`P`/`Q`/`H`/`V`), deletes, DECSDM
/// and sixels from structured choices, with the animation clock advanced in between. Oracles:
/// no panic; memory within the caps; animation state consistent (current frame in range, the
/// shown pixels are that frame); the snapshot replays to the same images, frame counts, current
/// frames and placements.
pub fn graphics(data: &[u8]) {
    let mut r = Bytes::new(data);
    let cols = 4 + u16::from(r.u8() % 40);
    let rows = 2 + u16::from(r.u8() % 10);
    let mut t = lb_term::Terminal::new(cols, rows, 20);
    let mut lim = lb_term::graphics::Limits {
        max_total_bytes: 1 << 16,
        max_frames: 1 + usize::from(r.u8() % 16),
        ..Default::default()
    };
    lim.max_image_bytes = lim.max_total_bytes;
    t.set_graphics_limits(lim);
    let mut now = 0u64;
    let keys = [
        "s", "v", "x", "y", "w", "h", "c", "r", "z", "X", "Y", "C", "P", "Q", "H", "V", "i", "p",
        "I", "U", "q",
    ];
    for _ in 0..(r.u8() % 48) {
        let op = r.u8();
        match op % 10 {
            0..=6 => {
                let action = b"tTfacpd"[usize::from(op % 7)] as char;
                let mut cmd = format!(
                    "\x1b_Ga={action},f={}",
                    [24, 32, 100][usize::from(r.u8() % 3)]
                );
                for _ in 0..(r.u8() % 8) {
                    let k = keys[usize::from(r.u8()) % keys.len()];
                    let v: i64 = match r.u8() % 4 {
                        0 => i64::from(r.u8() % 8),
                        1 => i64::from(r.u8()),
                        2 => -i64::from(r.u8()),
                        _ => i64::from(r.u32()),
                    };
                    cmd.push_str(&format!(",{k}={v}"));
                }
                if r.bool() {
                    cmd.push_str(",m=1");
                }
                let n = usize::from(r.u8() % 64);
                let payload: Vec<u8> = (0..n).map(|_| r.u8()).collect();
                cmd.push(';');
                cmd.push_str(&b64(&payload));
                cmd.push_str("\x1b\\");
                t.feed(cmd.as_bytes());
            }
            7 => {
                now += u64::from(r.u16());
                let _ = t.animate(now, r.bool());
            }
            8 => {
                let seq: &[u8] = [
                    &b"\x1b[?80h"[..],
                    b"\x1b[?80l",
                    b"\r\n",
                    b"\x1b[2J",
                    b"\x1bPq#1~-~\x1b\\",
                ][usize::from(r.u8() % 5)];
                t.feed(seq);
            }
            _ => {
                t.feed(format!("\x1b[{};{}H", r.u8() % 12, r.u8() % 40).as_bytes());
            }
        }
        let g = t.graphics();
        assert!(
            g.total_bytes() <= lim.max_total_bytes,
            "over the memory cap"
        );
        for img in g.images() {
            if let Some(a) = &img.anim {
                assert!(a.current < a.frames.len());
                assert!(a.frames.len() <= lim.max_frames.max(1));
                assert!(a.frames[a.current].rgba == img.data.rgba, "shown frame");
                let len = img.data.width as usize * img.data.height as usize * 4;
                assert!(a.frames.iter().all(|f| f.rgba.len() == len));
            }
        }
    }
    let snap = t.snapshot();

    let mut u = lb_term::Terminal::new(cols, rows, 20);
    u.set_graphics_limits(lim);
    u.feed_snapshot(&snap);
    let state = |t: &lb_term::Terminal| {
        let mut v: Vec<(u32, usize, usize)> = t
            .graphics()
            .images()
            .map(|i| {
                (
                    i.id,
                    i.anim.as_ref().map_or(1, |a| a.frames.len()),
                    i.anim.as_ref().map_or(0, |a| a.current),
                )
            })
            .collect();
        v.sort_unstable();
        v
    };
    assert_eq!(state(&t), state(&u), "images after replay");
    let pl = |t: &lb_term::Terminal| {
        let mut v: Vec<_> = t
            .graphics()
            .placements()
            .iter()
            .map(|p| (p.image_id, p.id, p.parent, p.rel, p.virtual_))
            .collect();
        v.sort_unstable();
        v
    };
    assert_eq!(pl(&t), pl(&u), "placements after replay");
}
