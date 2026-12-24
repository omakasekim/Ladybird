//! Images in the web client: the kitty graphics protocol (APC `_G…`), mirrored from
//! `lb-term/src/graphics/{mod,kitty}.rs` so placements, the cursor after a placement and deletes
//! land where lb_term puts them.
//!
//! The pixels are never decoded here. WASM memory only grows, so a 60 MB image would stay in the
//! heap for good; instead the transmitted bytes (PNG, or raw RGB/RGBA, maybe zlib) are handed to
//! JavaScript once ([`crate::WebTerm::gfx_take`]) and the browser decodes them
//! (`createImageBitmap`, `DecompressionStream`). What this module needs for exact cell maths is
//! the image size: `s`/`v` for raw pixels, the IHDR chunk for PNG.
//!
//! Sixel (DCS `q`) and iTerm2 (OSC 1337 `File=`) are not decoded either: a sequence of either
//! kind sets [`Gfx::resync`], and the client re-attaches the pane. lb_term's snapshot carries
//! every image as a kitty transmission plus `C=1` placements at their rows, so the server
//! sends the decoded pixels and positions, and this module only ever needs kitty. The same goes
//! for kitty features not mirrored here (animation, relative placements, zlib'd PNG).

use std::collections::HashMap;

use crate::emu::Emu;

/// lb_term's defaults (`graphics::Limits`), so an image refused there is refused here too.
pub const MAX_DIM: u32 = 10_000;
pub const MAX_IMAGE_BYTES: usize = 64 << 20;
pub const MAX_TOTAL_BYTES: usize = 160 << 20;
pub const MAX_IMAGES: usize = 1000;
pub const MAX_PLACEMENTS: usize = 4096;
pub const MAX_PAYLOAD_BYTES: usize = 96 << 20;
/// The parser drops longer APC strings (lb-term/src/vt/parser.rs `MAX_APC`).
pub const MAX_APC: usize = 64 << 20;

/// Pixel formats handed to JavaScript.
pub const FMT_PNG: u32 = 100;
pub const FMT_RGB: u32 = 24;
pub const FMT_RGBA: u32 = 32;

pub struct Img {
    pub id: u32,
    number: u32,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub compressed: bool,
    /// Bytes of the frame to show (base64-decoded) until JavaScript takes them.
    pub data: Option<Vec<u8>>,
    /// Animation frames (kitty `a=f`), root first, kept for `a=a c=` switches; empty for a
    /// still image. Only full-canvas replacing frames are mirrored (what lb_term's snapshot
    /// sends); anything else sets `lost`.
    frames: Vec<Frame>,
    /// Index of the frame shown.
    current: usize,
    /// The frames went out of step with lb_term: every frame command asks for a resync until
    /// the image is sent again.
    lost: bool,
    /// Bumps when the pixels change (a new transmission with the same id).
    pub generation: u32,
    bytes: usize,
    last_used: u64,
    seq: u64,
}

#[derive(Clone, Debug)]
struct Frame {
    format: u32,
    compressed: bool,
    data: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placement {
    pub image_id: u32,
    pub id: u32,
    /// Absolute line of the top row (primary screen), or screen row (alternate screen).
    pub line: i64,
    pub col: u16,
    pub alt: bool,
    pub cols: u16,
    pub rows: u16,
    pub src: [u32; 4],
    pub offset: (u16, u16),
    pub z: i32,
    pub virtual_: bool,
    /// Relative placement (`P=`, `Q=`): the parent (image id, placement id), and the offset
    /// from it in cells (`H=`, `V=`). It moves and goes with its parent.
    pub parent: Option<(u32, u32)>,
    pub rel: (i32, i32),
}

/// Max length of a chain of relative placements (lb_term `kitty::MAX_DEPTH`).
const MAX_DEPTH: usize = 8;
/// Max animation frames per image (lb_term `Limits::max_frames`).
const MAX_FRAMES: usize = 1000;

#[derive(Clone, Debug, Default)]
struct Cmd {
    action: u8,
    format: u32,
    medium: u8,
    compressed: bool,
    width: u32,
    height: u32,
    id: u32,
    number: u32,
    placement: u32,
    more: bool,
    src: [u32; 4],
    offset: (u16, u16),
    cols: u16,
    rows: u16,
    no_move: bool,
    virtual_: bool,
    z: i32,
    delete: u8,
    parent: u32,
    parent_placement: u32,
    rel: (i32, i32),
    /// `X=` and `Y=` as plain numbers (frame composition mode and background colour).
    xy_raw: (u32, u32),
    bad: bool,
}

struct Chunk {
    cmd: Cmd,
    payload: Vec<u8>,
    overflow: bool,
}

pub struct Gfx {
    pub images: HashMap<u32, Img>,
    pub placements: Vec<Placement>,
    total_bytes: usize,
    clock: u64,
    generation: u64,
    next_auto_id: u32,
    chunk: Option<Chunk>,
    /// Pixel size of one of the server terminal's cells (images are measured in those). The
    /// client sets it from `pane.attach`; lb_term's default is 8x16.
    pub cell_px: (u16, u16),
    /// Bumped on every image or placement change.
    pub revision: u32,
    /// Something only the server can resolve (sixel, iTerm2, an unmirrored kitty feature) went
    /// by: the client should re-attach for a fresh snapshot.
    pub resync: bool,
}

impl Default for Gfx {
    fn default() -> Self {
        Gfx {
            images: HashMap::new(),
            placements: Vec::new(),
            total_bytes: 0,
            clock: 0,
            generation: 0,
            next_auto_id: 1 << 31,
            chunk: None,
            cell_px: (8, 16),
            revision: 0,
            resync: false,
        }
    }
}

impl Gfx {
    /// RIS: everything goes; the cell size and the revision counter stay.
    pub fn reset(&mut self) {
        let (px, rev, generation) = (self.cell_px, self.revision.wrapping_add(1), self.generation);
        *self = Gfx::default();
        self.cell_px = px;
        self.revision = rev;
        self.generation = generation;
    }

    fn touch(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn alloc_id(&mut self) -> u32 {
        loop {
            let id = self.next_auto_id;
            self.next_auto_id = if id == u32::MAX { 1 << 31 } else { id + 1 };
            if !self.images.contains_key(&id) {
                return id;
            }
        }
    }

    fn by_number(&self, n: u32) -> Option<u32> {
        self.images
            .values()
            .filter(|i| i.number == n)
            .max_by_key(|i| i.seq)
            .map(|i| i.id)
    }

    fn remove_image(&mut self, id: u32) {
        if let Some(old) = self.images.remove(&id) {
            self.total_bytes -= old.bytes;
            self.placements.retain(|p| p.image_id != id);
            self.touch();
            self.drop_orphans();
        }
    }

    /// Placements whose parent is gone go too (kitty: a group is deleted together). Returns
    /// the images that lost placements.
    fn drop_orphans(&mut self) -> Vec<u32> {
        let mut gone = Vec::new();
        while self.placements.iter().any(|p| p.parent.is_some()) {
            let keys: Vec<(u32, u32)> =
                self.placements.iter().map(|p| (p.image_id, p.id)).collect();
            let before = self.placements.len();
            self.placements.retain(|p| match p.parent {
                Some(k) if !keys.contains(&k) => {
                    gone.push(p.image_id);
                    false
                }
                _ => true,
            });
            if self.placements.len() == before {
                break;
            }
            self.touch();
        }
        gone
    }

    /// Move the children of (`image`, `pid`) after their parent moved (it was replaced).
    fn reflow_children(&mut self, image: u32, pid: u32) {
        let mut stack = vec![(image, pid)];
        let mut guard = 0;
        while let Some(key) = stack.pop() {
            guard += 1;
            if guard > 64 {
                break;
            }
            let Some(par) = self
                .placements
                .iter()
                .find(|p| (p.image_id, p.id) == key && !p.virtual_)
                .map(|p| (p.line, p.col, p.alt))
            else {
                continue;
            };
            for c in self.placements.iter_mut().filter(|c| c.parent == Some(key)) {
                c.line = par.0 + i64::from(c.rel.1);
                c.col =
                    (i64::from(par.1) + i64::from(c.rel.0)).clamp(0, i64::from(u16::MAX)) as u16;
                c.alt = par.2;
                stack.push((c.image_id, c.id));
            }
        }
    }

    /// Room for `extra` more bytes in image `id`, evicting others, least recently used first
    /// (lb_term `reserve_for`).
    fn reserve_for(&mut self, id: u32, extra: usize) -> bool {
        if extra > MAX_TOTAL_BYTES {
            return false;
        }
        while self.total_bytes + extra > MAX_TOTAL_BYTES {
            let Some(old) = self
                .images
                .values()
                .filter(|i| i.id != id)
                .min_by_key(|i| i.last_used)
                .map(|i| i.id)
            else {
                return false;
            };
            self.remove_image(old);
        }
        true
    }

    fn touch_image(&mut self, id: u32) {
        let now = self.tick();
        if let Some(i) = self.images.get_mut(&id) {
            i.last_used = now;
        }
    }

    /// Store an image (replacing one with the same id), evicting the least recently used past
    /// the caps. False when the image alone is over the cap.
    fn store(&mut self, mut img: Img) -> bool {
        self.remove_image(img.id);
        let need = img.bytes;
        if need > MAX_TOTAL_BYTES {
            return false;
        }
        while !self.images.is_empty()
            && (self.total_bytes + need > MAX_TOTAL_BYTES || self.images.len() >= MAX_IMAGES)
        {
            let Some(old) = self
                .images
                .values()
                .min_by_key(|i| i.last_used)
                .map(|i| i.id)
            else {
                break;
            };
            self.remove_image(old);
        }
        self.generation += 1;
        img.generation = self.generation as u32;
        img.seq = self.generation;
        img.last_used = self.tick();
        self.total_bytes += need;
        self.images.insert(img.id, img);
        self.touch();
        true
    }

    fn add_placement(&mut self, p: Placement) {
        if p.id != 0 {
            self.placements
                .retain(|q| !(q.image_id == p.image_id && q.id == p.id));
        }
        if self.placements.len() >= MAX_PLACEMENTS {
            self.placements.remove(0);
        }
        self.touch_image(p.image_id);
        let key = (p.image_id, p.id);
        let child = p.parent.is_some();
        self.placements.push(p);
        self.touch();
        if !child || self.placements.iter().any(|q| q.parent == Some(key)) {
            self.reflow_children(key.0, key.1);
        }
        self.drop_orphans();
    }

    fn free_unreferenced(&mut self, candidates: &[u32]) {
        for &id in candidates {
            if !self.placements.iter().any(|p| p.image_id == id) {
                self.remove_image(id);
            }
        }
    }

    /// Drop placements whose lines left the scrollback, and alternate-screen placements when
    /// the alternate screen is not active (lb_term `Graphics::prune`).
    pub fn prune(&mut self, first_abs_line: i64, alt_active: bool) {
        let before = self.placements.len();
        self.placements.retain(|p| {
            if p.virtual_ {
                return true;
            }
            if p.alt {
                return alt_active;
            }
            p.line + i64::from(p.rows) > first_abs_line
        });
        if self.placements.len() != before {
            self.touch();
            self.drop_orphans();
        }
    }

    /// ED 2: the placements on the screen go (kitty spec); scrollback ones stay.
    pub fn clear_screen(&mut self, top: i64, rows: i64, alt: bool) {
        let before = self.placements.len();
        self.placements.retain(|p| {
            p.virtual_ || p.alt != alt || p.line + i64::from(p.rows) <= top || p.line >= top + rows
        });
        if self.placements.len() != before {
            self.touch();
            self.drop_orphans();
        }
    }

    /// Placements in the viewport, lowest z first (ties: lower image id first). `top_abs`:
    /// absolute line of viewport row 0.
    pub fn visible(&self, top_abs: i64, rows: u16, alt: bool) -> Vec<(&Placement, i64)> {
        let mut v: Vec<(&Placement, i64)> = self
            .placements
            .iter()
            .filter(|p| !p.virtual_ && p.alt == alt && self.images.contains_key(&p.image_id))
            .filter_map(|p| {
                let row = p.line - top_abs;
                (row + i64::from(p.rows) > 0 && row < i64::from(rows)).then_some((p, row))
            })
            .collect();
        v.sort_by_key(|(p, _)| (p.z, p.image_id));
        v
    }
}

// ---- control data ------------------------------------------------------------------------

fn parse(data: &[u8]) -> (Cmd, &[u8]) {
    let (ctrl, payload) = match data.iter().position(|&b| b == b';') {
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
            b'X' => {
                c.offset.0 = u16v(&mut c);
                c.xy_raw.0 = num().unwrap_or(0);
            }
            b'Y' => {
                c.offset.1 = u16v(&mut c);
                c.xy_raw.1 = num().unwrap_or(0);
            }
            b'c' => c.cols = u16v(&mut c),
            b'r' => c.rows = u16v(&mut c),
            b'C' => c.no_move = num() == Some(1),
            b'U' => c.virtual_ = num() == Some(1),
            b'z' => c.z = int().unwrap_or(0),
            b'P' => c.parent = num().unwrap_or(0),
            b'Q' => c.parent_placement = num().unwrap_or(0),
            b'H' => c.rel.0 = int().unwrap_or(0),
            b'V' => c.rel.1 = int().unwrap_or(0),
            _ => {}
        }
    }
    (c, payload)
}

/// Base64 as lb_term's decoder takes it: standard alphabet, whitespace skipped, padding
/// optional, trailing bits allowed. Decodes in place (the output is never longer).
fn b64_in_place(buf: &mut Vec<u8>) -> bool {
    fn val(b: u8) -> Option<u32> {
        Some(match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    }
    let (mut acc, mut n, mut w, mut pad) = (0u32, 0u32, 0usize, 0usize);
    for i in 0..buf.len() {
        let b = buf[i];
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            pad += 1;
            continue;
        }
        if pad > 0 {
            return false; // data after padding
        }
        let Some(v) = val(b) else { return false };
        acc = (acc << 6) | v;
        n += 1;
        if n == 4 {
            buf[w] = (acc >> 16) as u8;
            buf[w + 1] = (acc >> 8) as u8;
            buf[w + 2] = acc as u8;
            w += 3;
            acc = 0;
            n = 0;
        }
    }
    match n {
        0 => {}
        1 => return false,
        2 => {
            buf[w] = (acc >> 4) as u8;
            w += 1;
        }
        _ => {
            buf[w] = (acc >> 10) as u8;
            buf[w + 1] = (acc >> 2) as u8;
            w += 2;
        }
    }
    if pad > 2 {
        return false;
    }
    buf.truncate(w);
    true
}

/// Width and height from a PNG's IHDR, checked against the caps as lb_term's decoder does
/// before it allocates.
fn png_size(d: &[u8]) -> Option<(u32, u32)> {
    if d.len() < 24 || &d[..8] != b"\x89PNG\r\n\x1a\n" || &d[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([d[16], d[17], d[18], d[19]]);
    let h = u32::from_be_bytes([d[20], d[21], d[22], d[23]]);
    let ok = w > 0
        && h > 0
        && w <= MAX_DIM
        && h <= MAX_DIM
        && (w as usize).saturating_mul(h as usize).saturating_mul(4) <= MAX_IMAGE_BYTES;
    ok.then_some((w, h))
}

// ---- commands ----------------------------------------------------------------------------

/// A complete APC string (without `ESC _` and the terminator).
pub fn apc(e: &mut Emu, data: &[u8]) {
    if data.first() == Some(&b'G') {
        command(e, &data[1..]);
    }
}

fn command(e: &mut Emu, data: &[u8]) {
    let (cmd, payload) = parse(data);
    if let Some(mut ch) = e.gfx.chunk.take() {
        if ch.payload.len() + payload.len() > MAX_PAYLOAD_BYTES {
            ch.overflow = true;
            ch.payload = Vec::new();
        } else if !ch.overflow {
            ch.payload.extend_from_slice(payload);
        }
        if cmd.more {
            e.gfx.chunk = Some(ch);
            return;
        }
        if !ch.overflow {
            run(e, ch.cmd, ch.payload);
        }
        return;
    }
    if cmd.more && matches!(cmd.action, b't' | b'T' | b'q') {
        let overflow = payload.len() > MAX_PAYLOAD_BYTES;
        e.gfx.chunk = Some(Chunk {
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
    run(e, cmd, payload.to_vec());
}

fn run(e: &mut Emu, mut c: Cmd, payload: Vec<u8>) {
    if (c.id != 0 && c.number != 0) || c.bad {
        return;
    }
    match c.action {
        b't' | b'T' => {
            let Some(mut img) = load(e, &c, payload) else {
                return;
            };
            let id = if c.id != 0 { c.id } else { e.gfx.alloc_id() };
            img.id = id;
            if !e.gfx.store(img) {
                return;
            }
            if c.action == b'T' {
                c.id = id;
                place(e, &c);
            }
        }
        b'q' => {}
        b'p' => {
            let id = if c.id != 0 {
                c.id
            } else if c.number != 0 {
                e.gfx.by_number(c.number).unwrap_or(0)
            } else {
                0
            };
            c.id = id;
            if id != 0 && e.gfx.images.contains_key(&id) {
                place(e, &c);
            }
        }
        b'd' => delete(e, &c),
        b'f' | b'a' | b'c' => {
            let id = if c.id != 0 {
                c.id
            } else if c.number != 0 {
                e.gfx.by_number(c.number).unwrap_or(0)
            } else {
                0
            };
            if !e.gfx.images.contains_key(&id) {
                return;
            }
            match c.action {
                b'f' => frame(e, &c, id, payload),
                b'a' => control(e, &c, id),
                // Composing frames needs their pixels: the server's snapshot has the result.
                _ => lose_frames(e, id),
            }
        }
        _ => {}
    }
}

/// Check the transmission as lb_term's `load` does and keep the bytes for the browser.
fn load(e: &mut Emu, c: &Cmd, mut raw: Vec<u8>) -> Option<Img> {
    if c.medium != b'd' || raw.len() > MAX_PAYLOAD_BYTES || !b64_in_place(&mut raw) {
        return None;
    }
    let (width, height, png_len) = match c.format {
        24 | 32 => {
            let (w, h) = (c.width, c.height);
            if w == 0 || h == 0 || w > MAX_DIM || h > MAX_DIM {
                return None;
            }
            let px = w as usize * h as usize;
            if px.saturating_mul(4) > MAX_IMAGE_BYTES {
                return None;
            }
            // Compressed data is only inflated by the browser; its length is checked there
            // (a short image asks for a resync).
            if !c.compressed && raw.len() < px * (c.format / 8) as usize {
                return None;
            }
            (w, h, 0)
        }
        100 if c.compressed => {
            // zlib'd PNG: the size is inside the deflate stream. Rare; the server knows.
            e.gfx.resync = true;
            return None;
        }
        100 => {
            let (w, h) = png_size(&raw)?;
            (w, h, raw.len())
        }
        _ => return None,
    };
    Some(Img {
        id: 0,
        number: c.number,
        width,
        height,
        format: c.format,
        compressed: c.compressed,
        bytes: width as usize * height as usize * 4 + png_len,
        data: Some(raw),
        frames: Vec::new(),
        current: 0,
        lost: false,
        generation: 0,
        last_used: 0,
        seq: 0,
    })
}

/// Cells covered by `w` x `h` pixels plus the in-cell offset.
fn cells_for(px: (u16, u16), w: u32, h: u32, off: (u16, u16)) -> (u16, u16) {
    let cw = u32::from(px.0.max(1));
    let ch = u32::from(px.1.max(1));
    let cols = (w + u32::from(off.0))
        .div_ceil(cw)
        .clamp(1, u32::from(u16::MAX));
    let rows = (h + u32::from(off.1))
        .div_ceil(ch)
        .clamp(1, u32::from(u16::MAX));
    (cols as u16, rows as u16)
}

fn place(e: &mut Emu, c: &Cmd) {
    let Some(img) = e.gfx.images.get(&c.id) else {
        return;
    };
    let (iw, ih) = (img.width, img.height);
    let parent = if c.parent != 0 {
        match relative_parent(&e.gfx, c) {
            Some(p) => Some(p),
            None => return,
        }
    } else {
        None
    };
    let [sx, sy, sw, sh] = c.src;
    if sx >= iw || sy >= ih {
        return;
    }
    let sw = if sw == 0 { iw - sx } else { sw.min(iw - sx) };
    let sh = if sh == 0 { ih - sy } else { sh.min(ih - sy) };
    let px = e.gfx.cell_px;
    let (cols, rows) = match (c.cols, c.rows) {
        (0, 0) => cells_for(px, sw, sh, c.offset),
        (cols, 0) => {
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
        parent: None,
        rel: (0, 0),
    };
    if let Some((line, col, alt)) = parent {
        // Relative: positioned from the parent; the cursor never moves (kitty).
        p.parent = Some((c.parent, c.parent_placement));
        p.rel = c.rel;
        p.line = line + i64::from(c.rel.1);
        p.col = (i64::from(col) + i64::from(c.rel.0)).clamp(0, i64::from(u16::MAX)) as u16;
        p.alt = alt;
        e.gfx.add_placement(p);
        return;
    }
    if c.virtual_ {
        e.gfx.add_placement(p);
        return;
    }
    let (line, col, alt) = e.cursor_anchor();
    p.line = line;
    p.col = col;
    p.alt = alt;
    e.gfx.add_placement(p);
    if !c.no_move {
        e.move_after_image(col, cols, rows);
    }
}

/// A relative placement's parent (lb_term `relative_parent`): it exists, is not virtual, and
/// the chain has no cycle and is at most `MAX_DEPTH` long. Its (line, col, alt).
fn relative_parent(g: &Gfx, c: &Cmd) -> Option<(i64, u16, bool)> {
    if c.virtual_ {
        return None;
    }
    let find = |k: (u32, u32)| g.placements.iter().find(|p| (p.image_id, p.id) == k);
    let key = (c.parent, c.parent_placement);
    let me = (c.id, c.placement);
    let par = find(key)?;
    if par.virtual_ || key == me {
        return None;
    }
    let mut depth = 1;
    let mut cur = par.parent;
    while let Some(k) = cur {
        depth += 1;
        if k == me || depth > MAX_DEPTH {
            return None;
        }
        cur = find(k).and_then(|p| p.parent);
    }
    Some((par.line, par.col, par.alt))
}

// ---- animation: the frame lb_term shows ---------------------------------------------------
//
// The browser does not play animations; it shows the frame lb_term's state says is current.
// lb_term's snapshot sends every frame whole (`a=f,X=1` at full size) and then `a=a,c=`, which
// is exactly what is mirrored here. Other frame edits ask for a snapshot.

fn lose_frames(e: &mut Emu, id: u32) {
    if let Some(img) = e.gfx.images.get_mut(&id) {
        img.lost = true;
    }
    e.gfx.resync = true;
}

/// `a=f`.
fn frame(e: &mut Emu, c: &Cmd, id: u32, payload: Vec<u8>) {
    let Some(img) = e.gfx.images.get(&id) else {
        return;
    };
    let (iw, ih, n) = (img.width, img.height, img.frames.len().max(1));
    let (lost, root_gone) = (img.lost, img.frames.is_empty() && img.data.is_none());
    let (x, y, edit, base) = (c.src[0], c.src[1], usize::from(c.rows), usize::from(c.cols));
    if x >= iw || y >= ih || edit > n || base > n || (edit == 0 && n >= MAX_FRAMES) {
        return; // lb_term refuses it: nothing changes
    }
    let Some(f) = load(e, c, payload) else {
        return; // refused (or a zlib'd PNG, which already asked for a resync)
    };
    // Mirrored: a new whole frame that replaces the canvas (or is opaque), at full size,
    // while the root frame's bytes are still here.
    let mirrored = !lost
        && !root_gone
        && edit == 0
        && base == 0
        && x == 0
        && y == 0
        && (f.width, f.height) == (iw, ih)
        && (c.xy_raw.0 == 1 || c.format == 24);
    if !mirrored {
        lose_frames(e, id);
        return;
    }
    let canvas = iw as usize * ih as usize * 4;
    if !e.gfx.reserve_for(id, canvas) {
        return;
    }
    let g = &mut e.gfx;
    let Some(img) = g.images.get_mut(&id) else {
        return;
    };
    if img.frames.is_empty() {
        let root = Frame {
            format: img.format,
            compressed: img.compressed,
            data: img.data.clone().unwrap_or_default(),
        };
        img.frames.push(root);
    }
    img.frames.push(Frame {
        format: f.format,
        compressed: f.compressed,
        data: f.data.unwrap_or_default(),
    });
    img.bytes += canvas;
    g.total_bytes += canvas;
    g.touch();
}

/// `a=a`: only the current frame (`c=`) matters here.
fn control(e: &mut Emu, c: &Cmd, id: u32) {
    let g = &mut e.gfx;
    let Some(img) = g.images.get_mut(&id) else {
        return;
    };
    if img.lost {
        lose_frames(e, id);
        return;
    }
    let n = img.frames.len().max(1);
    let (r, cur) = (usize::from(c.rows), usize::from(c.cols));
    if r > n || cur > n || cur == 0 || cur - 1 == img.current {
        return;
    }
    img.current = cur - 1;
    let f = &img.frames[cur - 1];
    img.format = f.format;
    img.compressed = f.compressed;
    img.data = Some(f.data.clone());
    g.generation += 1;
    img.generation = g.generation as u32;
    g.touch();
}

fn delete(e: &mut Emu, c: &Cmd) {
    let free = c.delete.is_ascii_uppercase();
    let top = e.screen_top();
    let rows = e.rows() as i64;
    let (cline, ccol, alt) = e.cursor_anchor();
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
    let g = &mut e.gfx;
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
            let (id, pid) = (c.id, c.placement);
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
        touched.extend(g.drop_orphans());
    }
    if free {
        touched.sort_unstable();
        touched.dedup();
        g.free_unreferenced(&touched);
    }
}

// ---- the tap: graphics strings found in the byte stream -----------------------------------

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum TapState {
    #[default]
    Ground,
    Esc,
    Apc,
    /// SOS / PM: ignored up to the next ESC.
    Str,
    /// DCS header (params and intermediates) until its final byte.
    DcsHead,
    DcsBody,
    Osc,
    /// After `ESC [`, until the final byte.
    Csi,
    /// After `ESC (` to `ESC +`, until the final byte.
    Scs,
}

/// Where [`Tap::scan`] stopped, as an index into its input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    /// The byte that ends an APC string (the ESC); see [`Tap::take_apc`].
    Apc(usize),
    /// The final byte of a CSI for `ext::csi`; what came before it is [`Tap::head`].
    Csi(usize),
    /// The final byte of an escape for `ext::esc`.
    Esc(usize),
    /// The final byte of an SCS with a national set.
    National(usize),
}

/// Longest CSI kept; the functions looked for are shorter.
const MAX_CSI: usize = 128;

/// Follows `vte`'s view of string boundaries closely enough to find APC strings (kitty), DCS
/// `q` (sixel) and OSC 1337 (iTerm2) in the stream; the bytes still all go to `vte`, which
/// ignores these strings, so the grid is untouched.
#[derive(Default)]
pub struct Tap {
    state: TapState,
    apc: Vec<u8>,
    apc_overflow: bool,
    head: Vec<u8>,
}

impl Tap {
    /// Scan `bytes` up to the next thing the caller has to run itself, once the parser has
    /// caught up to it. Call again with the rest. `resync` is set for sixel and iTerm2
    /// sequences, and for colours vte reads differently from lb_term.
    pub fn scan(&mut self, bytes: &[u8], resync: &mut bool) -> Option<Hit> {
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            match self.state {
                TapState::Ground => {
                    // Fast path: nothing but text until the next ESC.
                    i += bytes[i..].iter().position(|&b| b == 0x1b)?;
                    self.state = TapState::Esc;
                }
                TapState::Esc => match b {
                    b'_' => {
                        self.state = TapState::Apc;
                        self.apc.clear();
                        self.apc_overflow = false;
                    }
                    b'X' | b'^' => self.state = TapState::Str,
                    b'P' => {
                        self.state = TapState::DcsHead;
                        self.head.clear();
                    }
                    b']' => {
                        self.state = TapState::Osc;
                        self.head.clear();
                    }
                    b'[' => {
                        self.state = TapState::Csi;
                        self.head.clear();
                    }
                    b'('..=b'+' => {
                        self.state = TapState::Scs;
                        self.head.clear();
                    }
                    b'6' | b'9' | b'N' | b'O' | b'V' | b'W' | b'n' | b'o' => {
                        self.state = TapState::Ground;
                        return Some(Hit::Esc(i));
                    }
                    0x1b => {}
                    0x18 | 0x1a => self.state = TapState::Ground,
                    // C0 controls execute without leaving the escape state (vte).
                    0x00..=0x1f => {}
                    // Intermediates, then a final byte: an ordinary escape, never a string.
                    _ => self.state = TapState::Ground,
                },
                TapState::Csi => {
                    let rest = &bytes[i..];
                    let end = rest
                        .iter()
                        .position(|&b| matches!(b, 0x40..=0x7e | 0x1b | 0x18 | 0x1a));
                    let part = &rest[..end.unwrap_or(rest.len())];
                    let Some(k) = end else {
                        let room = MAX_CSI.saturating_sub(self.head.len());
                        self.head.extend_from_slice(&part[..part.len().min(room)]);
                        return None;
                    };
                    i += k;
                    let last = bytes[i];
                    self.state = if last == 0x1b {
                        TapState::Esc
                    } else {
                        TapState::Ground
                    };
                    // Nearly always the whole CSI is here and is nothing special: no copy.
                    if last >= 0x40
                        && if self.head.is_empty() {
                            crate::ext::wants_csi(part, last)
                        } else {
                            self.head.extend_from_slice(part);
                            crate::ext::wants_csi(&self.head, last)
                        }
                    {
                        if self.head.is_empty() {
                            self.head.extend_from_slice(part);
                        }
                        return Some(Hit::Csi(i));
                    }
                }
                TapState::Scs => match b {
                    0x1b => self.state = TapState::Esc,
                    0x18 | 0x1a => self.state = TapState::Ground,
                    0x20..=0x2f => self.head.push(b),
                    0x30..=0x7e => {
                        self.state = TapState::Ground;
                        if !self.head.is_empty() || !matches!(b, b'B' | b'0') {
                            return Some(Hit::National(i));
                        }
                    }
                    _ => {}
                },
                TapState::Apc => {
                    let rest = &bytes[i..];
                    let end = rest.iter().position(|&b| matches!(b, 0x1b | 0x18 | 0x1a));
                    let take = end.unwrap_or(rest.len());
                    if !self.apc_overflow {
                        if self.apc.len() + take > MAX_APC {
                            self.apc_overflow = true;
                            self.apc = Vec::new();
                        } else {
                            self.apc.extend_from_slice(&rest[..take]);
                        }
                    }
                    let k = end?;
                    let at = i + k;
                    let term = bytes[at];
                    self.state = if term == 0x1b {
                        TapState::Esc
                    } else {
                        TapState::Ground
                    };
                    if term == 0x1b && !self.apc_overflow {
                        return Some(Hit::Apc(at));
                    }
                    self.apc.clear();
                    i = at;
                }
                TapState::Str | TapState::DcsBody => match b {
                    0x1b => self.state = TapState::Esc,
                    0x18 | 0x1a => self.state = TapState::Ground,
                    _ => {}
                },
                TapState::DcsHead => match b {
                    0x1b => self.state = TapState::Esc,
                    0x18 | 0x1a => self.state = TapState::Ground,
                    0x40..=0x7e => {
                        // Sixel: `DCS P1;P2;P3 q` with no intermediates.
                        if b == b'q'
                            && self
                                .head
                                .iter()
                                .all(|c| c.is_ascii_digit() || *c == b';' || *c == b':')
                        {
                            *resync = true;
                        }
                        self.state = TapState::DcsBody;
                    }
                    _ => {
                        if self.head.len() < 64 {
                            self.head.push(b);
                        }
                    }
                },
                TapState::Osc => match b {
                    0x07 | 0x18 | 0x1a | 0x1b => {
                        *resync |= colour_differs(&self.head);
                        self.state = if b == 0x1b {
                            TapState::Esc
                        } else {
                            TapState::Ground
                        };
                    }
                    _ => {
                        if self.head.len() < 64 {
                            self.head.push(b);
                            // `1337;F…` (File=, FilePart=, FileEnd) and `1337;MultipartFile=`.
                            if self.head.len() == 6
                                && self.head.starts_with(b"1337;")
                                && matches!(self.head[5], b'F' | b'M')
                            {
                                *resync = true;
                            }
                        }
                    }
                },
            }
            i += 1;
        }
        None
    }

    /// The CSI that `scan` just reported, without its introducer and final byte.
    pub fn head(&self) -> &[u8] {
        &self.head
    }

    /// The APC string that `scan` just reported.
    pub fn take_apc(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.apc)
    }
}

/// Does an OSC 4/10/11/12 set a colour that lb_term reads differently from vte: `rgbi:`, or `#`
/// and `rgb:` with a bad length or sign?
fn colour_differs(osc: &[u8]) -> bool {
    let mut parts = osc.split(|b| *b == b';');
    matches!(parts.next(), Some(b"4" | b"10" | b"11" | b"12"))
        && parts.any(|p| match p {
            [b'#', hex @ ..] => {
                !matches!(hex.len(), 3 | 6 | 9 | 12) || !hex.iter().all(u8::is_ascii_hexdigit)
            }
            _ => {
                p.starts_with(b"rgbi:")
                    || (p.starts_with(b"rgb:") && p.iter().any(|b| b"+-".contains(b)))
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_lb_terms_tolerance() {
        let mut v = b"aGVs bG8=".to_vec();
        assert!(b64_in_place(&mut v));
        assert_eq!(v, b"hello");
        let mut v = b"aGVsbG8".to_vec();
        assert!(b64_in_place(&mut v));
        assert_eq!(v, b"hello");
        let mut v = b"aGVsbG8=x".to_vec();
        assert!(!b64_in_place(&mut v));
        let mut v = b"a".to_vec();
        assert!(!b64_in_place(&mut v));
        let mut v = b"*AAA".to_vec();
        assert!(!b64_in_place(&mut v));
    }

    #[test]
    fn tap_finds_strings_across_chunks() {
        let mut t = Tap::default();
        let mut rs = false;
        assert_eq!(t.scan(b"hi\x1b_Ga=t;AA", &mut rs), None);
        let at = t.scan(b"AA\x1b\\x", &mut rs).unwrap();
        assert_eq!(at, Hit::Apc(2));
        assert_eq!(t.take_apc(), b"Ga=t;AAAA");
        // The rest after the ESC continues in Esc state.
        assert_eq!(t.scan(b"\\x", &mut rs), None);
        assert!(!rs);
        assert_eq!(t.scan(b"\x1bP0;1q#0~-\x1b\\", &mut rs), None);
        assert!(rs);
        let mut rs = false;
        t.scan(b"\x1b]1337;File=inline=1:AAAA\x07", &mut rs);
        assert!(rs);
        let mut rs = false;
        t.scan(b"\x1b]0;title\x07\x1bP$qm\x1b\\\x1b[1;2H\x1b(B", &mut rs);
        assert!(!rs);
        // CAN aborts an APC.
        assert_eq!(t.scan(b"\x1b_Gabc\x18\x1b\\", &mut rs), None);
    }
}
