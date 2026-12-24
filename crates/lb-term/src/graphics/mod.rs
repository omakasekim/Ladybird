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

pub mod anim;
pub mod budget;
mod decode;
pub mod files;
mod iterm;
mod kitty;
pub mod placeholder;
mod sixel;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::{ClearMode, Handler};

use crate::counting::Counting;
use kitty::b64;

pub use anim::{Anim, AnimState};
pub use budget::Budget;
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
    /// Max animation frames of one image (kitty `a=f`, GIF).
    pub max_frames: usize,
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
            max_frames: 1000,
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
    /// Changes whenever the shown pixels change, also on every animation frame (renderers
    /// key textures on (id, generation)).
    pub generation: u64,
    /// Animation frames and playback (kitty `a=f`/`a=a`/`a=c`, GIF). `data` is the current
    /// frame. `None` for still images.
    pub anim: Option<Box<Anim>>,
    /// The PNG it was sent as, kept for snapshots (cheaper than re-encoding). Dropped when the
    /// root frame is edited.
    png: Option<Arc<[u8]>>,
    last_used: u64,
    /// Store order (newest image with a number wins).
    seq: u64,
}

impl Image {
    fn bytes(&self) -> usize {
        let px = match &self.anim {
            Some(a) => a.bytes(),
            None => self.data.rgba.len(),
        };
        px + self.png.as_ref().map_or(0, |p| p.len())
    }

    /// A checksum of its (first) picture: the size and up to 4096 samples.
    fn sum(&self) -> u64 {
        let root = match &self.anim {
            Some(a) => &a.frames[0].rgba,
            None => &self.data.rgba,
        };
        let size = u64::from(self.data.width) << 32 | u64::from(self.data.height);
        let px = root.as_chunks::<8>().0;
        let step = px.len().div_ceil(4096).max(1);
        px.iter()
            .step_by(step)
            .fold(size, |h, p| crate::older::mix(h, u64::from_le_bytes(*p)))
    }

    /// Whether advancing the clock could change this image.
    pub fn animating(&self) -> bool {
        self.anim.as_ref().is_some_and(|a| a.playing())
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
    /// Relative placement (kitty `P=`/`Q=`): parent (image id, placement id) and the offset
    /// from its top-left in cells (`H=`, `V=`). It moves and goes with its parent.
    pub parent: Option<(u32, u32)>,
    pub rel: (i32, i32),
}

/// Images hung on one another are followed this far.
const MAX_DEPTH: usize = 16;

impl Placement {
    /// The first line below it.
    fn ends(&self) -> i64 {
        self.line + i64::from(self.rows)
    }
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
    /// The first command's control data as sent, with the `;` after it.
    ctrl: Vec<u8>,
    cmd: kitty::Cmd,
    payload: Vec<u8>,
    overflow: bool,
}

struct SixelState {
    dec: sixel::SixelDecoder,
    /// The DCS as sent so far, for a snapshot taken in the middle of it. Dropped past
    /// [`SIXEL_KEEP`].
    raw: Option<Vec<u8>>,
}

/// Longest sixel string a snapshot can hand over unfinished.
const SIXEL_KEEP: usize = 8 << 20;

struct Multipart {
    /// The `MultipartFile=` parameters as sent.
    head: Vec<u8>,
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
    /// Process-wide image budget (`graphics.max_mb`) and this terminal's ledger entry.
    budget: Budget,
    owner: Option<OwnerReg>,
    /// DECSDM (`CSI ? 80 h`): sixels are drawn at the top-left of the screen and do not scroll
    /// or move the cursor.
    pub(crate) sixel_display: bool,
    /// Placements with a parent exist (relative placements are rare: skip their bookkeeping).
    has_children: bool,
}

/// This terminal's entry in a [`Budget`], removed when the terminal goes.
struct OwnerReg {
    budget: Budget,
    id: u64,
    mail: Arc<AtomicBool>,
}

impl Drop for OwnerReg {
    fn drop(&mut self) {
        self.budget.unregister(self.id);
    }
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
            budget: Budget::global().clone(),
            owner: None,
            sixel_display: false,
            has_children: false,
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
        let budget = self.budget.clone();
        *self = Graphics::default();
        self.budget = budget;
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
            .max_by_key(|i| i.seq)
            .map(|i| i.id)
    }

    /// Use another image budget (tests; the default is [`Budget::global`]).
    pub fn set_budget(&mut self, b: Budget) {
        self.owner = None;
        self.budget = b;
        let ids: Vec<u32> = self.images.keys().copied().collect();
        for id in ids {
            self.ledger_put(id);
        }
    }

    /// Report image `id`'s current size to the budget, freeing what it evicts here.
    fn ledger_put(&mut self, id: u32) {
        let Some(bytes) = self.images.get(&id).map(Image::bytes) else {
            return;
        };
        let owner = match &self.owner {
            Some(r) => r.id,
            None => {
                let (id, mail) = self.budget.register();
                self.owner = Some(OwnerReg {
                    budget: self.budget.clone(),
                    id,
                    mail,
                });
                id
            }
        };
        for victim in self.budget.put(owner, id, bytes) {
            self.remove_image(victim);
        }
    }

    /// Free images other terminals chose for eviction under the global cap. Cheap when there
    /// is none (one atomic load).
    pub(crate) fn drain_mail(&mut self) {
        let Some(r) = &self.owner else {
            return;
        };
        if !r.mail.load(Ordering::Acquire) {
            return;
        }
        let o = r.id;
        for id in self.budget.take_mail(o) {
            if let Some(old) = self.images.remove(&id) {
                self.total_bytes -= old.bytes();
                self.placements.retain(|p| p.image_id != id);
                self.touch();
            }
        }
        self.drop_orphans();
    }

    fn touch_image(&mut self, id: u32) {
        self.clock += 1;
        let now = self.clock;
        if let Some(img) = self.images.get_mut(&id) {
            img.last_used = now;
            if let Some(r) = &self.owner {
                self.budget.touch(r.id, id);
            }
        }
    }

    /// Placements whose parent is gone go too (kitty: a group is deleted together). Returns
    /// their image ids.
    fn drop_orphans(&mut self) -> Vec<u32> {
        let mut gone = Vec::new();
        if !self.has_children {
            return gone;
        }
        loop {
            let keys: HashSet<(u32, u32)> =
                self.placements.iter().map(|p| (p.image_id, p.id)).collect();
            let before = self.placements.len();
            self.placements.retain(|p| match p.parent {
                Some(pp) if !keys.contains(&pp) => {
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
        self.has_children = self.placements.iter().any(|p| p.parent.is_some());
        gone
    }

    /// Move the children of (`image`, `pid`) after their parent moved.
    fn reflow_children(&mut self, image: u32, pid: u32) {
        if !self.has_children {
            return;
        }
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

    /// Advance the animations of `ids` (all when `None`) to `now` (ms, any monotonic clock).
    /// Images not in `ids` are rescheduled so they resume without racing when shown again.
    /// Returns the next time anything needs a new frame, or `None` (no wakeup needed).
    pub fn animate(&mut self, ids: Option<&[u32]>, now: u64) -> Option<u64> {
        self.drain_mail();
        let mut next: Option<u64> = None;
        let mut changed = false;
        for img in self.images.values_mut() {
            let Some(a) = img.anim.as_mut() else {
                continue;
            };
            if !a.playing() {
                continue;
            }
            if ids.is_some_and(|v| !v.contains(&img.id)) {
                a.reschedule();
                continue;
            }
            let (ch, due) = a.advance(now);
            if ch {
                img.data.rgba = a.frames[a.current].rgba.clone();
                self.generation += 1;
                img.generation = self.generation;
                changed = true;
            }
            if let Some(d) = due {
                next = Some(next.map_or(d, |n: u64| n.min(d)));
            }
        }
        if changed {
            self.touch();
        }
        next
    }

    /// Turn a just-stored still image into a playing GIF (frames composited by the decoder).
    /// `loops`: kitty `v` (1 = forever), `None` = play once.
    fn set_gif_frames(&mut self, id: u32, frames: Vec<decode::GifFrame>, loops: Option<u32>) {
        let Some(old) = self.images.get(&id).map(Image::bytes) else {
            return;
        };
        let extra: usize = frames.iter().skip(1).map(|f| f.data.len()).sum();
        if !self.reserve_for(id, extra) {
            return;
        }
        let Some(img) = self.images.get_mut(&id) else {
            return;
        };
        let mut a = Anim::new(img.data.rgba.clone());
        a.frames[0].gap = frames[0].delay_ms as i32;
        for f in frames.into_iter().skip(1) {
            a.frames.push(anim::Frame {
                rgba: f.data.into(),
                gap: f.delay_ms as i32,
            });
        }
        // A GIF without a loop count plays once (and waits at its last frame).
        let (state, loops) = match loops {
            Some(n) => (AnimState::Running, n),
            None => (AnimState::Loading, 0),
        };
        a.state = state;
        a.loops = loops;
        img.anim = Some(Box::new(a));
        self.resized(id, old);
    }

    /// Whether any image could change with time.
    pub fn any_animating(&self) -> bool {
        self.images.values().any(Image::animating)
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
            anim: None,
            png,
            last_used: 0,
            seq: 0,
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
        img.seq = self.generation;
        img.last_used = self.tick();
        self.total_bytes += need;
        self.images.insert(id, img);
        self.touch();
        self.ledger_put(id);
        true
    }

    /// Make room for `extra` more bytes of image `id` (a new frame), evicting other images.
    /// False when it cannot fit.
    fn reserve_for(&mut self, id: u32, extra: usize) -> bool {
        if extra > self.limits.max_total_bytes {
            return false;
        }
        while self.total_bytes + extra > self.limits.max_total_bytes {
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

    /// Re-count image `id` after its frames changed size; `old` is its previous byte count.
    fn resized(&mut self, id: u32, old: usize) {
        let Some(now) = self.images.get(&id).map(Image::bytes) else {
            return;
        };
        self.total_bytes = (self.total_bytes + now).saturating_sub(old);
        self.ledger_put(id);
    }

    fn remove_image(&mut self, id: u32) {
        if let Some(old) = self.images.remove(&id) {
            self.total_bytes -= old.bytes();
            self.placements.retain(|p| p.image_id != id);
            if let Some(r) = &self.owner {
                self.budget.remove(r.id, id);
            }
            self.touch();
            self.drop_orphans();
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
        self.touch_image(p.image_id);
        let key = (p.image_id, p.id);
        self.has_children |= p.parent.is_some();
        self.placements.push(p);
        self.touch();
        self.reflow_children(key.0, key.1);
        self.drop_orphans();
    }

    /// Placements a snapshot cannot put at a line: `first..top + rows` are the primary
    /// screen's lines, `top` its first screen row. With the ones placed relative to them; lines
    /// come out relative to the top of the screen.
    pub(crate) fn unanchored(&self, first: i64, top: i64, rows: usize) -> Vec<Placement> {
        let rows = rows as i64;
        let mut out: Vec<Placement> = Vec::new();
        let lost = |p: &Placement| match p.alt {
            true => !(0..rows).contains(&p.line),
            false => p.ends() > first && !(first..top + rows).contains(&p.line),
        };
        for p in &self.placements {
            if !p.virtual_ && p.parent.is_none() && lost(p) {
                out.push(p.clone());
            }
        }
        // Children after their parents (a child of a child comes in a later round).
        let mut from = 0;
        while from < out.len() {
            let parents: Vec<(u32, u32)> = out[from..].iter().map(|p| (p.image_id, p.id)).collect();
            from = out.len();
            for p in &self.placements {
                if p.parent.is_some_and(|k| parents.contains(&k)) && !out.contains(p) {
                    out.push(p.clone());
                }
            }
        }
        for p in &mut out {
            if !p.alt {
                p.line -= top;
            }
        }
        out
    }

    /// The lines of the primary screen are counted from another number now, `by` higher.
    pub(crate) fn shift_lines(&mut self, by: i64) {
        for p in self.placements.iter_mut().filter(|p| !p.alt && !p.virtual_) {
            p.line += by;
        }
    }

    /// Images with a kitty number, oldest first.
    pub(crate) fn numbers(&self) -> Vec<(u32, u32)> {
        let mut v: Vec<&Image> = self.images.values().filter(|i| i.number != 0).collect();
        v.sort_unstable_by_key(|i| i.seq);
        v.into_iter().map(|i| (i.id, i.number)).collect()
    }

    /// Put back the numbers of a snapshot's images: no command can give both an id and a number.
    pub(crate) fn set_numbers(&mut self, numbers: &[(u32, u32)]) {
        for &(id, number) in numbers {
            if let Some(img) = self.images.get_mut(&id) {
                self.generation += 1;
                img.seq = self.generation;
                img.number = number;
            }
        }
    }

    /// Put back a placement of a snapshot, if its image came along.
    pub(crate) fn restore_placement(&mut self, p: Placement) {
        if self.images.contains_key(&p.image_id) {
            self.add_placement(p);
        }
    }

    /// Images no placement uses any more are freed (uppercase kitty deletes).
    fn free_unreferenced(&mut self, candidates: &[u32]) {
        for &id in candidates {
            if !self.placements.iter().any(|p| p.image_id == id) {
                self.remove_image(id);
            }
        }
    }

    /// The sixel image was cut off: nothing of it is shown.
    pub(crate) fn dcs_cancel(&mut self) {
        self.sixel = None;
    }

    pub(crate) fn dcs_put(&mut self, bytes: &[u8]) {
        if let Some(s) = self.sixel.as_mut() {
            s.dec.feed(bytes);
            if let Some(raw) = s.raw.as_mut() {
                if raw.len() + bytes.len() > SIXEL_KEEP {
                    s.raw = None;
                } else {
                    raw.extend_from_slice(bytes);
                }
            }
        }
    }

    /// The sixel string being read, from its `ESC P`, for a snapshot.
    pub(crate) fn unfinished_sixel(&self) -> Option<&[u8]> {
        self.sixel.as_ref()?.raw.as_deref()
    }

    /// Transfers in several commands (kitty chunks, iTerm2 multipart) that have not ended:
    /// the commands sent so far, so that the rest completes them after a snapshot.
    pub(crate) fn snapshot_unfinished(&self, out: &mut Vec<u8>) {
        if let Some(ch) = self.chunk.as_ref().filter(|c| !c.overflow) {
            let mut parts = ch.payload.chunks(4096);
            out.extend_from_slice(b"\x1b_G");
            out.extend_from_slice(&ch.ctrl);
            out.extend_from_slice(parts.next().unwrap_or_default());
            out.extend_from_slice(b"\x1b\\");
            for p in parts {
                out.extend_from_slice(b"\x1b_Gm=1;");
                out.extend_from_slice(p);
                out.extend_from_slice(b"\x1b\\");
            }
        }
        if let Some(m) = self.multipart.as_ref().filter(|m| !m.overflow) {
            out.extend_from_slice(b"\x1b]1337;");
            out.extend_from_slice(&m.head);
            out.push(0x07);
            for p in m.b64.chunks(4096) {
                out.extend_from_slice(b"\x1b]1337;FilePart=");
                out.extend_from_slice(p);
                out.push(0x07);
            }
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
            self.drop_orphans();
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

    /// Where a snapshot that is to begin at line `first` has to begin instead, for the images on
    /// the screen (from line `top`): they are placed from their top row, or relative to an image
    /// that is.
    pub(crate) fn snapshot_first(&self, mut first: i64, top: i64) -> i64 {
        for p in &self.placements {
            if p.alt || p.virtual_ || p.ends() <= top {
                continue;
            }
            let (root, _) = self.root(p);
            if !root.virtual_ {
                first = first.min(root.line);
            }
        }
        first
    }

    /// The placement `p` hangs on in the end, and over how many others.
    fn root<'a>(&'a self, p: &'a Placement) -> (&'a Placement, usize) {
        let mut root = p;
        for depth in 0..MAX_DEPTH {
            let Some(key) = root.parent else {
                return (root, depth);
            };
            let mut all = self.placements.iter();
            match all.find(|q| (q.image_id, q.id) == key) {
                Some(q) => root = q,
                None => return (root, depth),
            }
        }
        (root, MAX_DEPTH)
    }

    /// A checksum of the images that begin in each line of the primary screen (older.rs).
    pub(crate) fn line_sums(&self) -> HashMap<i64, u64> {
        let mut images: HashMap<u32, u64> = HashMap::new();
        let mut lines: HashMap<i64, u64> = HashMap::new();
        for p in self.placements.iter().filter(|p| !p.alt && !p.virtual_) {
            let Some(img) = self.images.get(&p.image_id) else {
                continue;
            };
            let image = *images.entry(img.id).or_insert_with(|| img.sum());
            let at = crate::older::mix(u64::from(p.image_id) << 32 | u64::from(p.id), image);
            // Whatever order they are kept in.
            let sum = lines.entry(p.line).or_default();
            *sum = sum.wrapping_add(crate::older::mix(at, u64::from(p.col)));
        }
        lines
    }

    /// The lines of the primary screen move by `by`.
    pub(crate) fn move_lines(&mut self, by: i64) {
        let mut moved = false;
        for p in self.placements.iter_mut().filter(|p| !p.alt && !p.virtual_) {
            p.line += by;
            moved = true;
        }
        if moved {
            self.touch();
        }
    }

    /// Take over the images that begin in lines `lines` of an older part of the scrollback, which
    /// are `by` lines further down here. What is here already stays, also when there is no room for
    /// all.
    pub(crate) fn take_older(&mut self, from: &Graphics, lines: std::ops::Range<i64>, by: i64) {
        let mut new: Vec<(usize, Placement)> = Vec::new();
        for p in from.placements.iter().filter(|p| !p.alt && !p.virtual_) {
            let (root, depth) = from.root(p);
            if root.virtual_ || !lines.contains(&root.line) {
                continue;
            }
            let mut p = p.clone();
            p.line += by;
            let known = |q: &Placement| match p.id {
                0 => *q == p,
                id => (q.image_id, q.id) == (p.image_id, id),
            };
            if !self.placements.iter().any(known) {
                new.push((depth, p));
            }
        }
        if new.is_empty() {
            return;
        }
        let mut wanted: HashSet<u32> = new.iter().map(|(_, p)| p.image_id).collect();
        let mut images: Vec<&Image> = from.images.values().collect();
        images.retain(|i| wanted.contains(&i.id));
        // The newest one with a number is the one that is meant by it.
        images.sort_unstable_by_key(|i| std::cmp::Reverse(i.seq));
        for img in images {
            if let Some(mine) = self.images.get(&img.id) {
                if mine.sum() != img.sum() {
                    // Another image has its id by now.
                    wanted.remove(&img.id);
                }
                continue;
            }
            let need = img.bytes();
            if self.images.len() >= self.limits.max_images
                || self.total_bytes + need > self.limits.max_total_bytes
            {
                wanted.remove(&img.id);
                continue;
            }
            let mut img = img.clone();
            if self.by_number(img.number).is_some() {
                img.number = 0;
            }
            self.generation += 1;
            img.generation = self.generation;
            img.seq = self.generation;
            img.last_used = 0;
            let id = img.id;
            self.total_bytes += need;
            self.images.insert(id, img);
            self.ledger_put(id);
        }
        new.retain(|(_, p)| wanted.contains(&p.image_id) && self.images.contains_key(&p.image_id));
        // Children after their parents, and all of them before the ones that are here: the oldest
        // go first when there are too many.
        new.sort_by_key(|(depth, _)| *depth);
        let room = self
            .limits
            .max_placements
            .saturating_sub(self.placements.len());
        let new = new.into_iter().take(room).map(|(_, p)| p);
        self.placements.splice(0..0, new);
        self.has_children |= self.placements.iter().any(|p| p.parent.is_some());
        self.touch();
        self.drop_orphans();
    }

    /// Kitty commands that rebuild every image (transmit only, quiet), newest first until the
    /// snapshot budget, or `most` bytes, is spent. Placements are emitted separately at their rows.
    /// Images that are shown nowhere but above line `first` are left out.
    pub(crate) fn snapshot_images(&self, first: i64, most: usize, out: &mut Vec<u8>) {
        let mut above: HashSet<u32> = HashSet::new();
        let mut shown: HashSet<u32> = HashSet::new();
        for p in &self.placements {
            match p.alt || p.virtual_ || p.ends() > first {
                true => shown.insert(p.image_id),
                false => above.insert(p.image_id),
            };
        }
        let mut imgs: Vec<&Image> = self.images.values().collect();
        imgs.retain(|i| shown.contains(&i.id) || !above.contains(&i.id));
        imgs.sort_by_key(|i| std::cmp::Reverse(i.last_used));
        let mut budget = self.limits.snapshot_bytes.min(most);
        let mut chosen = Vec::new();
        for img in imgs {
            // The root frame (frame 1) is the image; `data` may be another frame.
            let root = img
                .anim
                .as_ref()
                .map_or(&img.data.rgba, |a| &a.frames[0].rgba);
            let (fmt, payload): (u32, Vec<u8>) = match &img.png {
                Some(p) => (100, p.to_vec()),
                None => (32, decode::deflate_zlib(root)),
            };
            let mut frames = Vec::new();
            let mut size = payload.len();
            if let Some(a) = &img.anim {
                for f in &a.frames[1..] {
                    let z = decode::deflate_zlib(&f.rgba);
                    size += z.len();
                    frames.push((f.gap, z));
                }
            }
            if size > budget {
                continue;
            }
            budget -= size;
            chosen.push((img, fmt, payload, frames));
        }
        // Oldest first, so LRU order survives the round trip.
        for (img, fmt, payload, frames) in chosen.into_iter().rev() {
            // Image numbers (`I=`) come with the exact part (exact.rs): `I` together with `i` is
            // an error in kitty.
            let (w, h) = (img.data.width, img.data.height);
            let mut keys = format!("a=t,q=2,i={},f={fmt}", img.id);
            if fmt == 32 {
                keys.push_str(&format!(",o=z,s={w},v={h}"));
            }
            kitty::write_chunked(out, &keys, &payload);
            let Some(a) = &img.anim else {
                continue;
            };
            for (gap, z) in frames {
                // Full frames over a transparent canvas, copied as they are.
                let keys = format!("a=f,q=2,i={},f=32,o=z,s={w},v={h},X=1,z={gap}", img.id);
                kitty::write_chunked(out, &keys, &z);
            }
            let id = img.id;
            if a.frames[0].gap != 0 {
                out.extend_from_slice(
                    format!("\x1b_Ga=a,q=2,i={id},r=1,z={}\x1b\\", a.frames[0].gap).as_bytes(),
                );
            }
            let mut ctl = format!("\x1b_Ga=a,q=2,i={id},c={}", a.current + 1);
            if a.loops > 0 {
                ctl.push_str(&format!(",v={}", a.loops));
            }
            // A spent loop count stays spent: it comes back stopped at its frame.
            let state = if a.parked && a.state == AnimState::Running {
                AnimState::Stopped
            } else {
                a.state
            };
            ctl.push_str(&format!(",s={}\x1b\\", state.code()));
            out.extend_from_slice(ctl.as_bytes());
        }
    }

    /// Modes of the graphics state (DECSDM), for the snapshot prelude.
    pub(crate) fn snapshot_modes(&self, out: &mut Vec<u8>) {
        if self.sixel_display {
            out.extend_from_slice(b"\x1b[?80h");
        }
    }

    /// Placement commands for the placements anchored at `line` (absolute for the primary
    /// screen, screen row for the alternate one). The cursor is at column 0 of that row in the
    /// rebuilding terminal; the bytes leave it there.
    pub(crate) fn snapshot_placements_at(&self, line: i64, alt: bool, out: &mut Vec<u8>) {
        for p in self
            .placements
            .iter()
            .filter(|p| !p.virtual_ && p.parent.is_none() && p.alt == alt && p.line == line)
        {
            if p.col > 0 {
                out.extend_from_slice(format!("\x1b[{}C", p.col).as_bytes());
            }
            out.extend_from_slice(kitty::placement_cmd(p).as_bytes());
            out.push(b'\r');
        }
    }

    /// Virtual placements (no position), emitted once anywhere, then relative placements,
    /// parents before children (they need no cursor).
    pub(crate) fn snapshot_virtual(&self, out: &mut Vec<u8>) {
        for p in self.placements.iter().filter(|p| p.virtual_) {
            out.extend_from_slice(kitty::placement_cmd(p).as_bytes());
        }
        if !self.has_children {
            return;
        }
        let depth = |p: &Placement| {
            let mut d = 0;
            let mut cur = p.parent;
            while let Some(k) = cur {
                d += 1;
                if d > MAX_DEPTH {
                    break;
                }
                cur = self
                    .placements
                    .iter()
                    .find(|q| (q.image_id, q.id) == k)
                    .and_then(|q| q.parent);
            }
            d
        };
        let mut kids: Vec<(usize, &Placement)> = self
            .placements
            .iter()
            .filter(|p| p.parent.is_some())
            .map(|p| (depth(p), p))
            .collect();
        kids.sort_by_key(|k| k.0);
        for (_, p) in kids {
            out.extend_from_slice(kitty::placement_cmd(p).as_bytes());
        }
    }

    /// Lines (primary, absolute) that carry placements, for the snapshot writer.
    pub(crate) fn placement_lines(&self, alt: bool) -> Vec<i64> {
        let mut v: Vec<i64> = self
            .placements
            .iter()
            .filter(|p| !p.virtual_ && p.parent.is_none() && p.alt == alt)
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
        h.gfx.drop_orphans();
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
        raw: Some({
            let p: Vec<String> = params.iter().map(u16::to_string).collect();
            format!("\x1bP{}q", p.join(";")).into_bytes()
        }),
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
    let display = h.gfx.sixel_display;
    let (line, col, alt) = if display {
        // DECSDM: the image starts at the top-left of the screen.
        let alt = h.term.mode().contains(TermMode::ALT_SCREEN);
        (screen_top(h), 0, alt)
    } else {
        cursor_anchor(h)
    };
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
        parent: None,
        rel: (0, 0),
    });
    if display {
        // Display mode: no scrolling, the cursor stays.
        return;
    }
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
                head: params.join(&b';'),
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
                && let Some(bytes) = b64(&m.b64)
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
    let (frames, loops) = if decode::is_gif(&f.data) {
        let lim = h.gfx.limits;
        decode::decode_gif_frames(&f.data, &caps, lim.max_frames, lim.max_image_bytes)
            .unwrap_or_default()
    } else {
        (Vec::new(), None)
    };
    let img = if let Some(first) = frames.first() {
        decode::Rgba {
            width: first.width,
            height: first.height,
            data: first.data.clone(),
        }
    } else {
        let Ok(img) = decode::decode_any(&f.data, &caps) else {
            return;
        };
        img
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
    if frames.len() > 1 {
        h.gfx.set_gif_frames(id, frames, loops);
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
        parent: None,
        rel: (0, 0),
    });
    move_after_image(h, col, cols.max(1), rows.max(1));
}

#[cfg(test)]
mod anim_tests;
#[cfg(test)]
mod tests;
