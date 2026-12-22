//! Kitty graphics protocol commands (APC `_G<keys>;<payload>`).
//! Spec: <https://sw.kovidgoyal.net/kitty/graphics-protocol/>.

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};

use super::{ImageData, Placement, cells_for, cursor_anchor, decode, move_after_image, screen_top};
use crate::counting::Counting;

const B64: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// Base64 decode that tolerates missing padding and embedded whitespace.
pub(crate) fn b64(data: &[u8]) -> Option<Vec<u8>> {
    if data.iter().any(|b| b.is_ascii_whitespace()) {
        let clean: Vec<u8> = data
            .iter()
            .copied()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        return B64.decode(clean).ok();
    }
    B64.decode(data).ok()
}

/// Parsed control data. Numbers default to 0, letters to their spec defaults.
#[derive(Clone, Debug, Default)]
pub(crate) struct Cmd {
    pub action: u8,
    pub quiet: u8,
    pub format: u32,
    pub medium: u8,
    pub compressed: bool,
    pub width: u32,
    pub height: u32,
    pub id: u32,
    pub number: u32,
    pub placement: u32,
    pub more: bool,
    pub src: [u32; 4],
    pub offset: (u16, u16),
    pub cols: u16,
    pub rows: u16,
    pub no_move: bool,
    pub virtual_: bool,
    pub z: i32,
    pub delete: u8,
    pub parent: u32,
    /// Keys with a value we could not parse.
    pub bad: bool,
}

pub(crate) fn parse(data: &[u8]) -> (Cmd, &[u8]) {
    let (ctrl, payload) = match memchr::memchr(b';', data) {
        Some(i) => (&data[..i], &data[i + 1..]),
        None => (data, &[][..]),
    };
    let mut c = Cmd {
        action: b't',
        format: 32,
        medium: b'd',
        delete: b'a',
        ..Cmd::default()
    };
    for kv in ctrl.split(|&b| b == b',') {
        if kv.len() < 3 || kv[1] != b'=' {
            if !kv.is_empty() {
                c.bad = true;
            }
            continue;
        }
        let key = kv[0];
        let val = &kv[2..];
        let num = || -> Option<u32> { std::str::from_utf8(val).ok()?.parse().ok() };
        let int = || -> Option<i32> { std::str::from_utf8(val).ok()?.parse().ok() };
        let ch = val[0];
        let u16v = |c: &mut Cmd| -> u16 {
            num()
                .map(|n| n.min(u32::from(u16::MAX)) as u16)
                .unwrap_or_else(|| {
                    c.bad = true;
                    0
                })
        };
        match key {
            b'a' => c.action = ch,
            b'd' => c.delete = ch,
            b't' => c.medium = ch,
            b'o' => c.compressed = ch == b'z',
            b'q' => c.quiet = num().unwrap_or(0).min(2) as u8,
            b'f' => c.format = num().unwrap_or(0),
            b's' => c.width = num().unwrap_or(0),
            b'v' => c.height = num().unwrap_or(0),
            b'i' => c.id = num().unwrap_or(0),
            b'I' => c.number = num().unwrap_or(0),
            b'p' => c.placement = num().unwrap_or(0),
            b'm' => c.more = num() == Some(1),
            b'x' => c.src[0] = num().unwrap_or(0),
            b'y' => c.src[1] = num().unwrap_or(0),
            b'w' => c.src[2] = num().unwrap_or(0),
            b'h' => c.src[3] = num().unwrap_or(0),
            b'X' => c.offset.0 = u16v(&mut c),
            b'Y' => c.offset.1 = u16v(&mut c),
            b'c' => c.cols = u16v(&mut c),
            b'r' => c.rows = u16v(&mut c),
            b'C' => c.no_move = num() == Some(1),
            b'U' => c.virtual_ = num() == Some(1),
            b'z' => c.z = int().unwrap_or(0),
            b'P' => c.parent = num().unwrap_or(0),
            // Accepted and ignored: S/O (file size/offset; the server's rewriter applies them),
            // N (usage hint), Q/H/V (relative placement), e.
            _ => {}
        }
    }
    (c, payload)
}

type Res<T> = Result<T, (&'static str, &'static str)>;

fn reply(h: &mut Counting<'_>, c: &Cmd, id: u32, result: Res<()>) {
    // No id and no number: nothing to answer to (kitty does not reply either).
    if id == 0 && c.number == 0 {
        return;
    }
    let msg = match &result {
        Ok(()) if c.quiet >= 1 => return,
        Err(_) if c.quiet >= 2 => return,
        Ok(()) => "OK".to_owned(),
        Err((code, m)) => format!("{code}:{m}"),
    };
    let mut keys = format!("i={id}");
    if c.number != 0 {
        keys.push_str(&format!(",I={}", c.number));
    }
    if c.placement != 0 {
        keys.push_str(&format!(",p={}", c.placement));
    }
    h.gfx.reply(format!("\x1b_G{keys};{msg}\x1b\\"));
}

pub(crate) fn command(h: &mut Counting<'_>, data: &[u8]) {
    let (cmd, payload) = parse(data);
    // A chunked transmission in progress: this is its next chunk (only m and q matter).
    if let Some(mut ch) = h.gfx.chunk.take() {
        if ch.payload.len() + payload.len() > h.gfx.limits.max_payload_bytes {
            ch.overflow = true;
            ch.payload = Vec::new();
        } else if !ch.overflow {
            ch.payload.extend_from_slice(payload);
        }
        if cmd.more {
            h.gfx.chunk = Some(ch);
            return;
        }
        if cmd.quiet > ch.cmd.quiet {
            ch.cmd.quiet = cmd.quiet;
        }
        if ch.overflow {
            let id = ch.cmd.id;
            reply(h, &ch.cmd, id, Err(("EFBIG", "image data too large")));
            return;
        }
        run(h, ch.cmd, &ch.payload);
        return;
    }
    if cmd.more && matches!(cmd.action, b't' | b'T' | b'q') {
        let overflow = payload.len() > h.gfx.limits.max_payload_bytes;
        h.gfx.chunk = Some(super::Chunk {
            cmd,
            payload: if overflow {
                Vec::new()
            } else {
                payload.to_vec()
            },
            overflow,
        });
        return;
    }
    run(h, cmd, payload);
}

fn run(h: &mut Counting<'_>, mut c: Cmd, payload: &[u8]) {
    if c.id != 0 && c.number != 0 {
        let id = c.id;
        reply(h, &c, id, Err(("EINVAL", "both i and I given")));
        return;
    }
    if c.bad {
        let id = c.id;
        reply(h, &c, id, Err(("EINVAL", "bad control data")));
        return;
    }
    match c.action {
        b't' | b'T' | b'q' => {
            let query = c.action == b'q';
            let res = load(h, &c, payload);
            let (data, png) = match res {
                Ok(d) => d,
                Err(e) => {
                    let id = c.id;
                    reply(h, &c, id, Err(e));
                    return;
                }
            };
            if query {
                let id = c.id;
                reply(h, &c, id, Ok(()));
                return;
            }
            // No i and no I: the image gets an internal id, but the client never asked for a
            // reply (one would land in the shell's input as typed text).
            let anon = c.id == 0 && c.number == 0;
            let id = if c.id != 0 { c.id } else { h.gfx.alloc_id() };
            let rid = if anon { 0 } else { id };
            if !h.gfx.store(id, c.number, data, png) {
                reply(h, &c, rid, Err(("ENOSPC", "image over the memory cap")));
                return;
            }
            if c.action == b'T' {
                c.id = id;
                let r = place(h, &c);
                reply(h, &c, rid, r);
            } else {
                reply(h, &c, rid, Ok(()));
            }
        }
        b'p' => {
            let id = if c.id != 0 {
                c.id
            } else if c.number != 0 {
                h.gfx.by_number(c.number).unwrap_or(0)
            } else {
                0
            };
            c.id = id;
            let r = if id == 0 || !h.gfx.images.contains_key(&id) {
                Err(("ENOENT", "no such image"))
            } else {
                place(h, &c)
            };
            reply(h, &c, id, r);
        }
        b'd' => delete(h, &c),
        b'f' | b'a' | b'c' => {
            let id = c.id;
            reply(h, &c, id, Err(("ENOTSUP", "animation is not supported")));
        }
        _ => {
            let id = c.id;
            reply(h, &c, id, Err(("EINVAL", "unknown action")));
        }
    }
}

/// Decode the transmitted pixels.
fn load(h: &mut Counting<'_>, c: &Cmd, payload: &[u8]) -> Res<(ImageData, Option<Arc<[u8]>>)> {
    if c.medium != b'd' {
        // Files are read by the server's rewriter, never by a terminal (docs/graphics.md).
        return Err(("EBADF", "Failed to read image file"));
    }
    let lim = h.gfx.limits;
    if payload.len() > lim.max_payload_bytes {
        return Err(("EFBIG", "image data too large"));
    }
    let raw = b64(payload).ok_or(("EINVAL", "bad base64"))?;
    let raw = if c.compressed {
        let max = match c.format {
            100 => lim.max_payload_bytes,
            _ => lim.max_image_bytes,
        };
        decode::inflate_zlib(&raw, max).map_err(|_| ("EINVAL", "bad zlib data"))?
    } else {
        raw
    };
    let caps = h.gfx.caps();
    match c.format {
        24 | 32 => {
            let bpp = (c.format / 8) as usize;
            let (w, hgt) = (c.width, c.height);
            if w == 0 || hgt == 0 {
                return Err(("EINVAL", "width and height are needed"));
            }
            if w > lim.max_dim || hgt > lim.max_dim {
                return Err(("EFBIG", "image too large"));
            }
            let px = w as usize * hgt as usize;
            if px.saturating_mul(4) > lim.max_image_bytes {
                return Err(("EFBIG", "image too large"));
            }
            if raw.len() < px * bpp {
                return Err(("ENODATA", "insufficient image data"));
            }
            let rgba: Vec<u8> = if bpp == 4 {
                raw[..px * 4].to_vec()
            } else {
                let mut v = Vec::with_capacity(px * 4);
                for p in raw[..px * 3].as_chunks::<3>().0 {
                    v.extend_from_slice(&[p[0], p[1], p[2], 255]);
                }
                v
            };
            Ok((
                ImageData {
                    width: w,
                    height: hgt,
                    rgba: rgba.into(),
                },
                None,
            ))
        }
        100 => {
            let img = decode::decode_png(&raw, &caps).map_err(|e| match e {
                decode::DecodeError::TooBig => ("EFBIG", "image too large"),
                decode::DecodeError::Timeout => ("ETIMEDOUT", "decoding took too long"),
                decode::DecodeError::Bad(_) => ("EBADPNG", "bad PNG data"),
            })?;
            Ok((
                ImageData {
                    width: img.width,
                    height: img.height,
                    rgba: img.data.into(),
                },
                Some(raw.into()),
            ))
        }
        _ => Err(("EINVAL", "unsupported format")),
    }
}

/// Create a placement for `c.id` at the cursor (or a virtual one).
fn place(h: &mut Counting<'_>, c: &Cmd) -> Res<()> {
    let Some(img) = h.gfx.images.get(&c.id) else {
        return Err(("ENOENT", "no such image"));
    };
    if c.parent != 0 {
        return Err(("EINVAL", "relative placements are not supported"));
    }
    let (iw, ih) = (img.data.width, img.data.height);
    let [sx, sy, sw, sh] = c.src;
    if sx >= iw || sy >= ih {
        return Err(("EINVAL", "source rectangle outside the image"));
    }
    let sw = if sw == 0 { iw - sx } else { sw.min(iw - sx) };
    let sh = if sh == 0 { ih - sy } else { sh.min(ih - sy) };
    let px = h.gfx.cell_px;
    let (cols, rows) = match (c.cols, c.rows) {
        (0, 0) => cells_for(px, sw, sh, c.offset),
        (cols, 0) => {
            // Rows from the aspect ratio.
            let hpx = u64::from(cols) * u64::from(px.0) * u64::from(sh) / u64::from(sw.max(1));
            (
                cols,
                (hpx.div_ceil(u64::from(px.1.max(1)))).clamp(1, 65535) as u16,
            )
        }
        (0, rows) => {
            let wpx = u64::from(rows) * u64::from(px.1) * u64::from(sw) / u64::from(sh.max(1));
            (
                (wpx.div_ceil(u64::from(px.0.max(1)))).clamp(1, 65535) as u16,
                rows,
            )
        }
        (cols, rows) => (cols, rows),
    };
    let mut p = Placement {
        image_id: c.id,
        id: c.placement,
        line: 0,
        col: 0,
        alt: false,
        cols,
        rows,
        src: c.src,
        offset: c.offset,
        z: c.z,
        virtual_: c.virtual_,
    };
    if c.virtual_ {
        h.gfx.add_placement(p);
        return Ok(());
    }
    let (line, col, alt) = cursor_anchor(h);
    p.line = line;
    p.col = col;
    p.alt = alt;
    h.gfx.add_placement(p);
    if !c.no_move {
        move_after_image(h, col, cols, rows);
    }
    Ok(())
}

fn delete(h: &mut Counting<'_>, c: &Cmd) {
    let free = c.delete.is_ascii_uppercase();
    let top = screen_top(h);
    let rows = alacritty_terminal::grid::Dimensions::screen_lines(h.term) as i64;
    let alt = h
        .term
        .mode()
        .contains(alacritty_terminal::term::TermMode::ALT_SCREEN);
    let (cline, ccol, _) = cursor_anchor(h);
    // Screen row of a placement's top, in the current screen's coordinates.
    let screen_row = |p: &Placement| if p.alt { p.line } else { p.line - top };
    let hits_cell = |p: &Placement, row: i64, col: i64| {
        !p.virtual_
            && p.alt == alt
            && row >= screen_row(p)
            && row < screen_row(p) + i64::from(p.rows)
            && col >= i64::from(p.col)
            && col < i64::from(p.col) + i64::from(p.cols)
    };
    let x = i64::from(c.src[0]) - 1;
    let y = i64::from(c.src[1]) - 1;
    let cursor_row = if alt { cline } else { cline - top };
    let mut touched: Vec<u32> = Vec::new();
    let g = &mut *h.gfx;
    let before = g.placements.len();
    let keep = |p: &Placement, gone: bool, touched: &mut Vec<u32>| {
        if gone {
            touched.push(p.image_id);
        }
        !gone
    };
    match c.delete.to_ascii_lowercase() {
        b'a' => g.placements.retain(|p| {
            let on = !p.virtual_
                && p.alt == alt
                && screen_row(p) + i64::from(p.rows) > 0
                && screen_row(p) < rows;
            keep(p, on, &mut touched)
        }),
        b'i' => {
            let id = c.id;
            let pid = c.placement;
            g.placements.retain(|p| {
                let on = p.image_id == id && (pid == 0 || p.id == pid);
                keep(p, on, &mut touched)
            });
            if pid == 0 {
                touched.push(id);
            }
        }
        b'n' => {
            if let Some(id) = g.by_number(c.number) {
                let pid = c.placement;
                g.placements.retain(|p| {
                    let on = p.image_id == id && (pid == 0 || p.id == pid);
                    keep(p, on, &mut touched)
                });
                if pid == 0 {
                    touched.push(id);
                }
            }
        }
        b'c' => g
            .placements
            .retain(|p| keep(p, hits_cell(p, cursor_row, i64::from(ccol)), &mut touched)),
        b'p' => g
            .placements
            .retain(|p| keep(p, hits_cell(p, y, x), &mut touched)),
        b'q' => {
            let z = c.z;
            g.placements
                .retain(|p| keep(p, p.z == z && hits_cell(p, y, x), &mut touched))
        }
        b'x' => g.placements.retain(|p| {
            let on = !p.virtual_
                && p.alt == alt
                && x >= i64::from(p.col)
                && x < i64::from(p.col) + i64::from(p.cols);
            keep(p, on, &mut touched)
        }),
        b'y' => g.placements.retain(|p| {
            let on = !p.virtual_
                && p.alt == alt
                && y >= screen_row(p)
                && y < screen_row(p) + i64::from(p.rows);
            keep(p, on, &mut touched)
        }),
        b'z' => {
            let z = c.z;
            g.placements.retain(|p| {
                let on = !p.virtual_ && p.alt == alt && p.z == z;
                keep(p, on, &mut touched)
            })
        }
        b'r' => {
            let lo = c.src[0];
            let hi = if c.src[1] == 0 { u32::MAX } else { c.src[1] };
            g.placements.retain(|p| {
                let on = p.image_id >= lo && p.image_id <= hi;
                keep(p, on, &mut touched)
            });
            touched.extend(g.images.keys().copied().filter(|&i| i >= lo && i <= hi));
        }
        _ => {}
    }
    if g.placements.len() != before {
        g.touch();
    }
    if free {
        touched.sort_unstable();
        touched.dedup();
        g.free_unreferenced(&touched);
    }
}

/// Kitty command that recreates placement `p` at the cursor without moving it.
pub(crate) fn placement_cmd(p: &Placement) -> String {
    let mut s = format!(
        "\x1b_Ga=p,q=2,C=1,i={},c={},r={}",
        p.image_id, p.cols, p.rows
    );
    if p.id != 0 {
        s.push_str(&format!(",p={}", p.id));
    }
    if p.virtual_ {
        s.push_str(",U=1");
    }
    let [x, y, w, hh] = p.src;
    for (k, v) in [('x', x), ('y', y), ('w', w), ('h', hh)] {
        if v != 0 {
            s.push_str(&format!(",{k}={v}"));
        }
    }
    if p.offset.0 != 0 {
        s.push_str(&format!(",X={}", p.offset.0));
    }
    if p.offset.1 != 0 {
        s.push_str(&format!(",Y={}", p.offset.1));
    }
    if p.z != 0 {
        s.push_str(&format!(",z={}", p.z));
    }
    s.push_str("\x1b\\");
    s
}

/// Write a direct transmission of `payload` with control `keys`, in 4096-byte base64 chunks.
pub(crate) fn write_chunked(out: &mut Vec<u8>, keys: &str, payload: &[u8]) {
    let enc = B64.encode(payload);
    let bytes = enc.as_bytes();
    if bytes.len() <= 4096 {
        out.extend_from_slice(format!("\x1b_G{keys};").as_bytes());
        out.extend_from_slice(bytes);
        out.extend_from_slice(b"\x1b\\");
        return;
    }
    let mut first = true;
    let mut chunks = bytes.chunks(4096).peekable();
    while let Some(ch) = chunks.next() {
        let more = u8::from(chunks.peek().is_some());
        if first {
            out.extend_from_slice(format!("\x1b_G{keys},m={more};").as_bytes());
            first = false;
        } else {
            out.extend_from_slice(format!("\x1b_Gm={more};").as_bytes());
        }
        out.extend_from_slice(ch);
        out.extend_from_slice(b"\x1b\\");
    }
}
