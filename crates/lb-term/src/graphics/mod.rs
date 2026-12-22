//! Terminal images: the kitty graphics protocol (APC `_G`), sixel (DCS `q`) and iTerm2 inline
//! images (OSC 1337 `File=`). See docs/graphics.md.
//!
//! Images live per terminal in [`Graphics`], with memory caps and LRU eviction. Placements are
//! anchored to absolute lines (primary screen), so they scroll with the text and survive in the
//! scrollback until their lines are evicted. Alternate-screen placements are anchored to screen
//! rows and dropped when the alternate screen is left.
//!
//! Files are never read here: the server rewrites file transmissions into direct ones with
//! [`files::FileRewriter`] before the bytes reach any terminal, so the server's terminal, every
//! GUI mirror and the raw scrollback log all see the same bytes.

mod decode;
pub mod files;
mod iterm;
mod kitty;
pub mod placeholder;
mod sixel;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::{ClearMode, Handler};

use crate::counting::Counting;

pub use files::{FileRewriter, FileRules};

/// Size and time caps. Defaults are documented in docs/graphics.md.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Max width or height of one image, in pixels.
    pub max_dim: u32,
    /// Max decoded size of one image (RGBA bytes).
    pub max_image_bytes: usize,
    /// Max decoded bytes of all images of one terminal; older ones are evicted (LRU).
    pub max_total_bytes: usize,
    pub max_images: usize,
    pub max_placements: usize,
    /// Max transmitted (base64) bytes of one image, chunked or not.
    pub max_payload_bytes: usize,
    /// Max time to decode one image.
    pub decode_time: Duration,
    /// Max encoded image bytes put into one snapshot.
    pub snapshot_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_dim: 10_000,
            max_image_bytes: 64 << 20,
            max_total_bytes: 160 << 20,
            max_images: 1000,
            max_placements: 4096,
            max_payload_bytes: 96 << 20,
            decode_time: Duration::from_secs(2),
            snapshot_bytes: 64 << 20,
        }
    }
}

/// Decoded pixels, RGBA8 (straight alpha), row-major.
#[derive(Clone, Debug)]
pub struct ImageData {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
}

/// One stored image.
#[derive(Clone, Debug)]
pub struct Image {
    pub id: u32,
    /// Kitty image number (`I=`), 0 = none.
    pub number: u32,
    pub data: ImageData,
    /// Changes whenever the pixels change (renderers key textures on (id, generation)).
    pub generation: u64,
    /// The PNG it was sent as, kept for snapshots (cheaper than re-encoding).
    png: Option<Arc<[u8]>>,
    last_used: u64,
}

impl Image {
    fn bytes(&self) -> usize {
        self.data.rgba.len() + self.png.as_ref().map_or(0, |p| p.len())
    }
}

/// Where an image is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placement {
    pub image_id: u32,
    /// Kitty placement id (`p=`), 0 = none.
    pub id: u32,
    /// Absolute line of the top row (primary screen), or screen row (alternate screen).
    pub line: i64,
    pub col: u16,
    pub alt: bool,
    /// Cells covered.
    pub cols: u16,
    pub rows: u16,
    /// Source rectangle in image pixels (x, y, w, h); w/h 0 = to the edge.
    pub src: [u32; 4],
    /// Pixel offset inside the first cell (`X=`, `Y=`).
    pub offset: (u16, u16),
    pub z: i32,
    /// Unicode-placeholder (virtual) placement: no position of its own; shown by U+10EEEE cells.
    pub virtual_: bool,
}

/// A placement as seen in the current viewport (for renderers).
#[derive(Clone, Debug)]
pub struct VisiblePlacement<'a> {
    pub image: &'a Image,
    pub placement: &'a Placement,
    /// Viewport row of the placement's top (may be negative when its top scrolled out).
    pub row: i64,
    pub col: u16,
}

/// File-transmission policy for this terminal. Terminals never read files themselves (see
/// the module docs), so this only selects the error answered for t=f/t/s.
#[derive(Clone, Copy, Debug, Default)]
pub struct Policy {}

struct Chunk {
    cmd: kitty::Cmd,
    payload: Vec<u8>,
    overflow: bool,
}

struct SixelState {
    dec: sixel::SixelDecoder,
}

struct Multipart {
    file: iterm::ItermFile,
    b64: Vec<u8>,
    overflow: bool,
}

/// All images of one terminal.
pub struct Graphics {
    images: HashMap<u32, Image>,
    placements: Vec<Placement>,
    total_bytes: usize,
    clock: u64,
    generation: u64,
    next_auto_id: u32,
    chunk: Option<Chunk>,
    sixel: Option<SixelState>,
    multipart: Option<Multipart>,
    /// Replies go through the terminal's event queue, so they keep their order with
    /// alacritty's own replies (DA, DSR...): programs send DA1 last as a sentinel.
    pub(crate) listener: Option<crate::Listener>,
    pub limits: Limits,
    /// Pixel size of one cell used to size images in cells. Set with
    /// `Terminal::set_cell_pixels` from the GUI's real cell size (server and GUI mirror get the
    /// same value, see docs/graphics.md); the same value answers `CSI 14 t`. Default 8x16.
    pub(crate) cell_px: (u16, u16),
    /// Bumped on every change, so renderers can skip unchanged frames.
    revision: u64,
}

impl Default for Graphics {
    fn default() -> Self {
        Graphics {
            images: HashMap::new(),
            placements: Vec::new(),
            total_bytes: 0,
            clock: 0,
            generation: 0,
            next_auto_id: 1 << 31,
            chunk: None,
            sixel: None,
            multipart: None,
            listener: None,
            limits: Limits::default(),
            cell_px: (8, 16),
            revision: 0,
        }
    }
}

impl Graphics {
    pub(crate) fn with_listener(l: crate::Listener) -> Graphics {
        Graphics {
            listener: Some(l),
            ..Graphics::default()
        }
    }

    /// Changes on every image or placement change.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_empty(&self) -> bool {
        self.images.is_empty()
    }

    pub fn image(&self, id: u32) -> Option<&Image> {
        self.images.get(&id)
    }

    pub fn images(&self) -> impl Iterator<Item = &Image> {
        self.images.values()
    }

    pub fn placements(&self) -> &[Placement] {
        &self.placements
    }

    /// Decoded bytes held.
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// Virtual (unicode-placeholder) placement for `image_id` / `placement_id` (0 = any).
    pub fn virtual_placement(&self, image_id: u32, placement_id: u32) -> Option<&Placement> {
        self.placements.iter().rev().find(|p| {
            p.virtual_ && p.image_id == image_id && (placement_id == 0 || p.id == placement_id)
        })
    }

    /// Queue a reply for the program (dropped by terminals with replies off).
    pub(crate) fn reply(&mut self, r: String) {
        if let Some(l) = &self.listener {
            use alacritty_terminal::event::EventListener as _;
            l.send_event(alacritty_terminal::event::Event::PtyWrite(r));
        }
    }

    /// Drop every image and placement (RIS).
    pub(crate) fn reset(&mut self) {
        let listener = self.listener.take();
        let limits = self.limits;
        let cell_px = self.cell_px;
        let revision = self.revision + 1;
        let generation = self.generation;
        *self = Graphics::default();
        self.listener = listener;
        self.limits = limits;
        self.cell_px = cell_px;
        self.revision = revision;
        self.generation = generation;
    }

    fn touch(&mut self) {
        self.revision += 1;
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

    /// Newest image with kitty number `n`.
    fn by_number(&self, n: u32) -> Option<u32> {
        self.images
            .values()
            .filter(|i| i.number == n)
            .max_by_key(|i| i.generation)
            .map(|i| i.id)
    }

    /// Store an image (replacing one with the same id and its placements), evicting old ones
    /// past the caps. Returns false when the image alone is over the cap.
    fn store(&mut self, id: u32, number: u32, data: ImageData, png: Option<Arc<[u8]>>) -> bool {
        self.remove_image(id);
        let mut img = Image {
            id,
            number,
            data,
            generation: 0,
            png,
            last_used: 0,
        };
        let need = img.bytes();
        if need > self.limits.max_total_bytes {
            return false;
        }
        while !self.images.is_empty()
            && (self.total_bytes + need > self.limits.max_total_bytes
                || self.images.len() >= self.limits.max_images)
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
        img.generation = self.generation;
        img.last_used = self.tick();
        self.total_bytes += need;
        self.images.insert(id, img);
        self.touch();
        true
    }

    fn remove_image(&mut self, id: u32) {
        if let Some(old) = self.images.remove(&id) {
            self.total_bytes -= old.bytes();
            self.placements.retain(|p| p.image_id != id);
            self.touch();
        }
    }

    fn add_placement(&mut self, p: Placement) {
        if p.id != 0 {
            self.placements
                .retain(|q| !(q.image_id == p.image_id && q.id == p.id));
        }
        if self.placements.len() >= self.limits.max_placements {
            self.placements.remove(0);
        }
        if let Some(img) = self.images.get_mut(&p.image_id) {
            self.clock += 1;
            img.last_used = self.clock;
        }
        self.placements.push(p);
        self.touch();
    }

    /// Images no placement uses any more are freed (uppercase kitty deletes).
    fn free_unreferenced(&mut self, candidates: &[u32]) {
        for &id in candidates {
            if !self.placements.iter().any(|p| p.image_id == id) {
                self.remove_image(id);
            }
        }
    }

    pub(crate) fn dcs_put(&mut self, bytes: &[u8]) {
        if let Some(s) = self.sixel.as_mut() {
            s.dec.feed(bytes);
        }
    }

    /// Drop placements whose lines left the scrollback, and alternate-screen placements when
    /// the alternate screen is not active.
    pub(crate) fn prune(&mut self, first_abs_line: i64, alt_active: bool) {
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
        }
    }

    fn caps(&self) -> decode::Caps {
        decode::Caps {
            max_width: self.limits.max_dim,
            max_height: self.limits.max_dim,
            max_bytes: self.limits.max_image_bytes,
            deadline: Instant::now() + self.limits.decode_time,
        }
    }

    /// Visible placements in the viewport, lowest z first (ties: lower image id first).
    /// `top_abs`: absolute line of viewport row 0; `rows`: viewport rows; `alt`: alt screen
    /// active (only alternate-screen placements are shown then).
    pub fn visible(&self, top_abs: i64, rows: u16, alt: bool) -> Vec<VisiblePlacement<'_>> {
        let mut v: Vec<VisiblePlacement<'_>> = self
            .placements
            .iter()
            .filter(|p| !p.virtual_ && p.alt == alt)
            .filter_map(|p| {
                let row = p.line - top_abs;
                if row + i64::from(p.rows) <= 0 || row >= i64::from(rows) {
                    return None;
                }
                Some(VisiblePlacement {
                    image: self.images.get(&p.image_id)?,
                    placement: p,
                    row,
                    col: p.col,
                })
            })
            .collect();
        v.sort_by_key(|p| (p.placement.z, p.image.id));
        v
    }

    /// Kitty commands that rebuild every image (transmit only, quiet), newest first until the
    /// snapshot budget is spent. Placements are emitted separately at their rows.
    pub(crate) fn snapshot_images(&self, out: &mut Vec<u8>) {
        let mut imgs: Vec<&Image> = self.images.values().collect();
        imgs.sort_by_key(|i| std::cmp::Reverse(i.last_used));
        let mut budget = self.limits.snapshot_bytes;
        let mut chosen = Vec::new();
        for img in imgs {
            let (fmt, payload): (u32, Vec<u8>) = match &img.png {
                Some(p) => (100, p.to_vec()),
                None => (32, decode::deflate_zlib(&img.data.rgba)),
            };
            if payload.len() > budget {
                continue;
            }
            budget -= payload.len();
            chosen.push((img, fmt, payload));
        }
        // Oldest first, so LRU order survives the round trip.
        for (img, fmt, payload) in chosen.into_iter().rev() {
            // Image numbers (`I=`) are not kept: `I` together with `i` is an error in kitty.
            let mut keys = format!("a=t,q=2,i={},f={fmt}", img.id);
            if fmt == 32 {
                keys.push_str(&format!(",o=z,s={},v={}", img.data.width, img.data.height));
            }
            kitty::write_chunked(out, &keys, &payload);
        }
    }

    /// Placement commands for the placements anchored at `line` (absolute for the primary
    /// screen, screen row for the alternate one). The cursor is at column 0 of that row in the
    /// rebuilding terminal; the bytes leave it there.
    pub(crate) fn snapshot_placements_at(&self, line: i64, alt: bool, out: &mut Vec<u8>) {
        for p in self
            .placements
            .iter()
            .filter(|p| !p.virtual_ && p.alt == alt && p.line == line)
        {
            if p.col > 0 {
                out.extend_from_slice(format!("\x1b[{}C", p.col).as_bytes());
            }
            out.extend_from_slice(kitty::placement_cmd(p).as_bytes());
            out.push(b'\r');
        }
    }

    /// Virtual placements (no position), emitted once anywhere.
    pub(crate) fn snapshot_virtual(&self, out: &mut Vec<u8>) {
        for p in self.placements.iter().filter(|p| p.virtual_) {
            out.extend_from_slice(kitty::placement_cmd(p).as_bytes());
        }
    }

    /// Lines (primary, absolute) that carry placements, for the snapshot writer.
    pub(crate) fn placement_lines(&self, alt: bool) -> Vec<i64> {
        let mut v: Vec<i64> = self
            .placements
            .iter()
            .filter(|p| !p.virtual_ && p.alt == alt)
            .map(|p| p.line)
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }
}

// ---- glue called from the parser handler --------------------------------------------------

/// Cursor anchor (line, col, alt) in placement coordinates.
fn cursor_anchor(h: &Counting<'_>) -> (i64, u16, bool) {
    let g = h.term.grid();
    let alt = h.term.mode().contains(TermMode::ALT_SCREEN);
    let line = i64::from(g.cursor.point.line.0);
    let col = g.cursor.point.column.0 as u16;
    if alt {
        (line, col, true)
    } else {
        let top = (h.extra.evicted + g.history_size() as u64) as i64;
        (top + line, col, false)
    }
}

/// Absolute line of screen row 0 (primary) or 0 (alternate).
fn screen_top(h: &Counting<'_>) -> i64 {
    if h.term.mode().contains(TermMode::ALT_SCREEN) {
        0
    } else {
        (h.extra.evicted + h.term.grid().history_size() as u64) as i64
    }
}

/// Move the cursor as after a kitty placement: `cols` right, `rows - 1` down (scrolling).
fn move_after_image(h: &mut Counting<'_>, col: u16, cols: u16, rows: u16) {
    for _ in 1..rows.max(1) {
        h.linefeed();
    }
    let last = h.term.columns().saturating_sub(1);
    let c = (usize::from(col) + usize::from(cols)).min(last);
    h.goto_col(c);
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

pub(crate) fn apc(h: &mut Counting<'_>, data: &[u8]) {
    if data.first() == Some(&b'G') {
        kitty::command(h, &data[1..]);
    }
}

pub(crate) fn on_clear_screen(h: &mut Counting<'_>, mode: &ClearMode) {
    if h.gfx.placements.is_empty() || !matches!(mode, ClearMode::All) {
        return;
    }
    // ED 2 clears the images on the screen (kitty spec); scrollback images stay.
    let top = screen_top(h);
    let alt = h.term.mode().contains(TermMode::ALT_SCREEN);
    let rows = h.term.screen_lines() as i64;
    let before = h.gfx.placements.len();
    h.gfx.placements.retain(|p| {
        p.virtual_ || p.alt != alt || p.line + i64::from(p.rows) <= top || p.line >= top + rows
    });
    if h.gfx.placements.len() != before {
        h.gfx.touch();
    }
}

pub(crate) fn dcs_hook(h: &mut Counting<'_>, params: &[u16], intermediates: &[u8], action: char) {
    h.gfx.sixel = None;
    if action != 'q' || !intermediates.is_empty() {
        return;
    }
    let lim = h.gfx.limits;
    let max_side = lim
        .max_dim
        .min(((lim.max_image_bytes / 4) as f64).sqrt() as u32 * 4);
    h.gfx.sixel = Some(SixelState {
        dec: sixel::SixelDecoder::new(
            params,
            [0, 0, 0, 255],
            max_side,
            max_side,
            Instant::now() + lim.decode_time,
        ),
    });
}

pub(crate) fn dcs_unhook(h: &mut Counting<'_>) {
    let Some(s) = h.gfx.sixel.take() else {
        return;
    };
    let Some(img) = s.dec.finish() else {
        return;
    };
    if img.rgba.len() > h.gfx.limits.max_image_bytes {
        return;
    }
    let (line, col, alt) = cursor_anchor(h);
    let (cols, rows) = cells_for(h.gfx.cell_px, img.width, img.height, (0, 0));
    let id = h.gfx.alloc_id();
    let data = ImageData {
        width: img.width,
        height: img.height,
        rgba: img.rgba.into(),
    };
    if !h.gfx.store(id, 0, data, None) {
        return;
    }
    h.gfx.add_placement(Placement {
        image_id: id,
        id: 0,
        line,
        col,
        alt,
        cols,
        rows,
        src: [0; 4],
        offset: (0, 0),
        z: 0,
        virtual_: false,
    });
    // Sixel scrolling mode (xterm): the cursor ends on the line below the image, at the
    // column the image started.
    for _ in 0..rows {
        h.linefeed();
    }
    h.goto_col(usize::from(col));
}

/// XTSMGRAPHICS: report 256 colour registers and the largest sixel image (the text area in
/// graphics cells, capped by the sixel size limit). ReGIS is not supported.
pub(crate) fn xtsmgraphics(h: &mut Counting<'_>, item: u16, action: u16) {
    let lim = h.gfx.limits;
    let max_side = lim
        .max_dim
        .min(((lim.max_image_bytes / 4) as f64).sqrt() as u32);
    let r = match (item, action) {
        // 1 read, 2 reset, 3 set, 4 read maximum: the register count is fixed.
        (1, 1..=4) => "\x1b[?1;0;256S".to_owned(),
        (2, 1..=4) => {
            let w = (h.term.columns() as u32 * u32::from(h.gfx.cell_px.0)).min(max_side);
            let ht = (h.term.screen_lines() as u32 * u32::from(h.gfx.cell_px.1)).min(max_side);
            let (w, ht) = if action == 4 {
                (max_side, max_side)
            } else {
                (w, ht)
            };
            format!("\x1b[?2;0;{w};{ht}S")
        }
        (i, _) if i == 1 || i == 2 => format!("\x1b[?{i};2;0S"),
        (i, _) => format!("\x1b[?{i};1;0S"),
    };
    h.gfx.reply(r);
}

pub(crate) fn osc_1337(h: &mut Counting<'_>, params: &[&[u8]]) {
    let max = h.gfx.limits.max_payload_bytes;
    let Some(msg) = iterm::parse(params, max) else {
        return;
    };
    match msg {
        iterm::Osc1337::File(f) => iterm_show(h, f),
        iterm::Osc1337::MultipartStart(f) => {
            h.gfx.multipart = Some(Multipart {
                file: f,
                b64: Vec::new(),
                overflow: false,
            });
        }
        iterm::Osc1337::FilePart(part) => {
            if let Some(m) = h.gfx.multipart.as_mut() {
                if m.b64.len() + part.len() > max {
                    m.overflow = true;
                    m.b64 = Vec::new();
                } else if !m.overflow {
                    m.b64.extend_from_slice(&part);
                }
            }
        }
        iterm::Osc1337::FileEnd => {
            if let Some(mut m) = h.gfx.multipart.take()
                && !m.overflow
                && let Some(bytes) = kitty::b64(&m.b64)
            {
                m.file.data = bytes;
                iterm_show(h, m.file);
            }
        }
        iterm::Osc1337::Other => {}
    }
}

fn iterm_show(h: &mut Counting<'_>, f: iterm::ItermFile) {
    if !f.inline {
        return; // downloads are not supported
    }
    let caps = h.gfx.caps();
    let Ok(img) = decode::decode_any(&f.data, &caps) else {
        return;
    };
    let cols_now = h.term.columns() as u16;
    let rows_now = h.term.screen_lines() as u16;
    let (cols, rows) =
        iterm::cell_extent(&f, img.width, img.height, h.gfx.cell_px, cols_now, rows_now);
    let (line, col, alt) = cursor_anchor(h);
    let id = h.gfx.alloc_id();
    let data = ImageData {
        width: img.width,
        height: img.height,
        rgba: img.data.into(),
    };
    if !h.gfx.store(id, 0, data, None) {
        return;
    }
    h.gfx.add_placement(Placement {
        image_id: id,
        id: 0,
        line,
        col,
        alt,
        cols: cols.max(1),
        rows: rows.max(1),
        src: [0; 4],
        offset: (0, 0),
        z: 0,
        virtual_: false,
    });
    move_after_image(h, col, cols.max(1), rows.max(1));
}

#[cfg(test)]
mod tests;
