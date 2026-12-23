//! Terminal images on the GPU: one RGBA atlas for every image placement (kitty graphics, sixel,
//! iTerm2) of every pane, and the code that turns `lb_term` placements into quads in cell space.
//!
//! Images are keyed by their pane-scoped image key; each entry remembers the image generation
//! it holds. A new generation of the same size (an animation frame, an edited frame) is
//! uploaded into the same slot, so animations never grow the atlas; a different size gets a new
//! slot. The atlas is a shelf packer like the glyph atlases; when it is full it is cleared
//! (`generation` bumps) and callers rebuild every pane's image quads (see
//! `PaneView::images_stale`). Images larger than [`MAX_SIDE`] are downscaled once on the CPU
//! before upload.

use std::collections::HashMap;

use lb_term::Terminal;
use lb_term::graphics::ImageData;

use super::atlas::{Alloc, Packer};
use super::{Inst, K_IMAGE};

/// Largest image side kept in the atlas (bigger images are downscaled to fit).
pub const MAX_SIDE: u32 = 2048;

#[derive(Clone, Copy, Debug)]
struct Entry {
    /// Texel rect in the atlas (x, y, w, h).
    uv: [f32; 4],
    /// Scale from image pixels to atlas texels.
    scale: f32,
    /// Image generation in the slot.
    generation: u64,
    /// Source image size (a same-size new generation reuses the slot).
    src: (u32, u32),
}

pub struct ImageUpload {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

pub struct ImageAtlas {
    packer: Packer,
    entries: HashMap<u64, Entry>,
    uploads: Vec<ImageUpload>,
    grow: Option<u32>,
    /// Bumped when the atlas is cleared.
    pub generation: u64,
}

impl ImageAtlas {
    pub fn new(size: u32, max: u32) -> ImageAtlas {
        ImageAtlas {
            packer: Packer::new(size, max),
            entries: HashMap::new(),
            uploads: Vec::new(),
            grow: None,
            generation: 0,
        }
    }

    pub fn size(&self) -> u32 {
        self.packer.size()
    }

    pub fn take_grow(&mut self) -> Option<u32> {
        self.grow.take()
    }

    pub fn take_uploads(&mut self) -> Vec<ImageUpload> {
        std::mem::take(&mut self.uploads)
    }

    fn clear(&mut self) {
        self.packer.clear();
        self.entries.clear();
        self.uploads.clear();
        self.generation += 1;
    }

    /// Atlas texel rect and image->texel scale for an image, uploading it if needed.
    pub fn get(&mut self, key: u64, generation: u64, img: &ImageData) -> Option<([f32; 4], f32)> {
        if let Some(e) = self.entries.get_mut(&key) {
            if e.generation == generation {
                return Some((e.uv, e.scale));
            }
            if e.src == (img.width, img.height) {
                // Same size: overwrite the slot (animation frames).
                let (w, h, data, _) = fit(img, MAX_SIDE);
                e.generation = generation;
                self.uploads.push(ImageUpload {
                    x: e.uv[0] as u32,
                    y: e.uv[1] as u32,
                    w,
                    h,
                    data,
                });
                return Some((e.uv, e.scale));
            }
        }
        if img.width == 0 || img.height == 0 {
            return None;
        }
        let (w, h, data, scale) = fit(img, MAX_SIDE);
        let slot = loop {
            match self.packer.alloc(w, h) {
                Alloc::Ok(s) => break s,
                Alloc::Grow(n) => {
                    self.packer.grow(n);
                    self.grow = Some(n);
                }
                Alloc::Full => {
                    // Start over; callers notice the generation bump and rebuild the frame.
                    self.clear();
                    match self.packer.alloc(w, h) {
                        Alloc::Ok(s) => break s,
                        _ => return None,
                    }
                }
            }
        };
        let uv = [slot.x as f32, slot.y as f32, w as f32, h as f32];
        self.uploads.push(ImageUpload {
            x: slot.x,
            y: slot.y,
            w,
            h,
            data,
        });
        self.entries.insert(
            key,
            Entry {
                uv,
                scale,
                generation,
                src: (img.width, img.height),
            },
        );
        Some((uv, scale))
    }
}

/// When animated images play (setting `graphics_animation`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimMode {
    /// Only while the window has focus (default).
    Focused,
    Always,
    Off,
}

impl AnimMode {
    pub fn from_setting(v: Option<&serde_json::Value>) -> AnimMode {
        match v.and_then(|v| v.as_str()) {
            Some("always") => AnimMode::Always,
            Some("off") => AnimMode::Off,
            _ => AnimMode::Focused,
        }
    }
}

/// Advance `t`'s on-screen animations to `now_ms` (a monotonic clock in ms; tests pass a fake
/// one), or hold them when `mode` says so. Returns when the next frame is due (`None`: no
/// wakeup needed: nothing animates, or paused).
pub fn animate(t: &mut Terminal, mode: AnimMode, window_focused: bool, now_ms: u64) -> Option<u64> {
    let play = match mode {
        AnimMode::Always => true,
        AnimMode::Focused => window_focused,
        AnimMode::Off => false,
    };
    if play {
        t.animate(now_ms, true)
    } else {
        t.pause_animations();
        None
    }
}

/// Downscale (box filter) so both sides are at most `max`. Returns (w, h, rgba, scale).
fn fit(img: &ImageData, max: u32) -> (u32, u32, Vec<u8>, f32) {
    let (w, h) = (img.width, img.height);
    if w <= max && h <= max {
        return (w, h, img.rgba.to_vec(), 1.0);
    }
    let s = (max as f32 / w as f32).min(max as f32 / h as f32);
    let nw = ((w as f32 * s) as u32).max(1);
    let nh = ((h as f32 * s) as u32).max(1);
    let mut out = vec![0u8; nw as usize * nh as usize * 4];
    for y in 0..nh {
        let y0 = (y as u64 * h as u64 / nh as u64) as u32;
        let y1 = (((y + 1) as u64 * h as u64 / nh as u64) as u32)
            .max(y0 + 1)
            .min(h);
        for x in 0..nw {
            let x0 = (x as u64 * w as u64 / nw as u64) as u32;
            let x1 = (((x + 1) as u64 * w as u64 / nw as u64) as u32)
                .max(x0 + 1)
                .min(w);
            let mut acc = [0u32; 4];
            for sy in y0..y1 {
                let row = (sy as usize * w as usize) * 4;
                for sx in x0..x1 {
                    let i = row + sx as usize * 4;
                    for (k, a) in acc.iter_mut().enumerate() {
                        *a += u32::from(img.rgba[i + k]);
                    }
                }
            }
            let n = (y1 - y0) * (x1 - x0);
            let o = (y as usize * nw as usize + x as usize) * 4;
            for k in 0..4 {
                out[o + k] = (acc[k] / n.max(1)) as u8;
            }
        }
    }
    (nw, nh, out, nw as f32 / w as f32)
}

/// Geometry of a pane's cell grid in physical pixels.
#[derive(Clone, Copy, Debug)]
pub struct CellSpace {
    /// Top-left of cell (0, 0).
    pub x: f32,
    pub y: f32,
    /// Cell size.
    pub cw: f32,
    pub ch: f32,
    /// Clip rect (x0, y0, x1, y1): the pane's content area.
    pub clip: [f32; 4],
    /// Only what ends on row 0: the line sliding in above the view (term/scroll.rs).
    pub first_row: bool,
}

/// Which images to emit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    /// z < 0: drawn under the text.
    Below,
    /// z >= 0: drawn over the text.
    Above,
}

fn image_inst(rect: [f32; 4], uv: [f32; 4], clip: [f32; 4]) -> Inst {
    Inst {
        rect,
        uv,
        color: [1.0, 1.0, 1.0, 1.0],
        p: [0.0, 0.0, K_IMAGE, 0.0],
        clip,
    }
}

/// The part of a placement's cell box the image covers, as fractions of the box (each in
/// (0, 1]). kitty draws an image at its natural pixel size when the program gave neither `c=`
/// nor `r=`, keeps its aspect when it gave one of them, and stretches it over the box only
/// when it gave both. A placement keeps only its box (and a snapshot re-sends it as `c=`/`r=`),
/// so infer which from the box: a box exactly as big as the natural size needs is natural, one
/// whose other side follows from the aspect is aspect-kept, anything else fills. (An explicit
/// box that happens to equal the derived one is drawn natural / aspect-kept: within one cell
/// of kitty, and never distorted.) `src` is the source rect size, `off` the in-cell offset and
/// `px` the terminal's cell size, all in terminal pixels.
pub fn covered(src: (u32, u32), cells: (u16, u16), off: (u16, u16), px: (u16, u16)) -> (f32, f32) {
    let (sw, sh) = (u64::from(src.0.max(1)), u64::from(src.1.max(1)));
    let (pw, ph) = (u64::from(px.0.max(1)), u64::from(px.1.max(1)));
    let (cols, rows) = (u64::from(cells.0.max(1)), u64::from(cells.1.max(1)));
    let (ox, oy) = (u64::from(off.0), u64::from(off.1));
    let (bw, bh) = (cols * pw, rows * ph);
    let frac = |w: u64, h: u64| {
        (
            (w as f32 / bw as f32).clamp(0.0, 1.0),
            (h as f32 / bh as f32).clamp(0.0, 1.0),
        )
    };
    if (sw + ox).div_ceil(pw) == cols && (sh + oy).div_ceil(ph) == rows {
        return frac(sw + ox, sh + oy);
    }
    // c= given: rows from the aspect (as lb-term derives them).
    let h = bw * sh / sw;
    if h.div_ceil(ph).max(1) == rows {
        return frac(bw, h.max(1));
    }
    // r= given: columns from the aspect.
    let w = bh * sw / sh;
    if w.div_ceil(pw).max(1) == cols {
        return frac(w.max(1), bh);
    }
    (1.0, 1.0)
}

/// Push image quads for `term`'s visible placements (and unicode placeholders, which count as
/// z = 0) on `layer`. `pane_key` scopes image ids to the pane. Placements are drawn inside
/// their cell box at the size [`covered`] infers (natural, aspect-kept or stretched, as kitty
/// does), scaled from the terminal's cell pixels to the real cell size.
pub fn push_images(
    atlas: &mut ImageAtlas,
    term: &Terminal,
    pane_key: u32,
    space: &CellSpace,
    layer: Layer,
    out: &mut Vec<Inst>,
) {
    let g = term.graphics();
    if g.is_empty() {
        return;
    }
    for vp in term.visible_images() {
        if space.first_row && vp.row + i64::from(vp.placement.rows) != 1 {
            continue;
        }
        let below = vp.placement.z < 0;
        if below != (layer == Layer::Below) {
            continue;
        }
        let img = vp.image;
        let key = (u64::from(pane_key) << 32) | u64::from(img.id);
        let Some((uv, scale)) = atlas.get(key, img.generation, &img.data) else {
            continue;
        };
        let p = vp.placement;
        let [sx, sy, sw, sh] = p.src;
        let sw = if sw == 0 {
            img.data.width - sx.min(img.data.width)
        } else {
            sw
        };
        let sh = if sh == 0 {
            img.data.height - sy.min(img.data.height)
        } else {
            sh
        };
        let x = space.x + f32::from(vp.col) * space.cw;
        let y = space.y + vp.row as f32 * space.ch;
        let (fx, fy) = covered((sw, sh), (p.cols, p.rows), p.offset, term.cell_pixels());
        let w = f32::from(p.cols) * space.cw * fx;
        let h = f32::from(p.rows) * space.ch * fy;
        // In-cell pixel offsets are in the terminal's cell pixels (8x16 until the GUI sets
        // its own), scaled to the real cell size.
        let (pw, ph) = term.cell_pixels();
        let ox = f32::from(p.offset.0) * space.cw / f32::from(pw.max(1));
        let oy = f32::from(p.offset.1) * space.ch / f32::from(ph.max(1));
        let tuv = [
            uv[0] + sx as f32 * scale,
            uv[1] + sy as f32 * scale,
            (sw as f32 * scale).min(uv[2]),
            (sh as f32 * scale).min(uv[3]),
        ];
        out.push(image_inst(
            [x + ox, y + oy, (w - ox).max(1.0), (h - oy).max(1.0)],
            tuv,
            space.clip,
        ));
    }
    if layer == Layer::Above {
        push_placeholders(atlas, term, pane_key, space, out);
    }
}

/// Unicode-placeholder cells: each cell shows its (row, col) part of the image fitted into
/// the virtual placement's c x r box (aspect kept, centred).
fn push_placeholders(
    atlas: &mut ImageAtlas,
    term: &Terminal,
    pane_key: u32,
    space: &CellSpace,
    out: &mut Vec<Inst>,
) {
    let g = term.graphics();
    if !g.placements().iter().any(|p| p.virtual_) {
        return;
    }
    let rows = if space.first_row { 1 } else { term.rows() };
    for r in 0..usize::from(rows) {
        let cells = term.placeholder_cells(r);
        for pc in cells {
            let Some(vp) = g.virtual_placement(pc.image_id, pc.placement_id) else {
                continue;
            };
            let Some(img) = g.image(pc.image_id) else {
                continue;
            };
            let key = (u64::from(pane_key) << 32) | u64::from(img.id);
            let Some((uv, _)) = atlas.get(key, img.generation, &img.data) else {
                continue;
            };
            let (bc, br) = (f32::from(vp.cols.max(1)), f32::from(vp.rows.max(1)));
            // Box in cell units; fit the image (aspect kept) and centre it.
            let box_w = bc * space.cw;
            let box_h = br * space.ch;
            let iw = img.data.width as f32;
            let ih = img.data.height as f32;
            let s = (box_w / iw).min(box_h / ih);
            let (dw, dh) = (iw * s, ih * s);
            let (dx, dy) = ((box_w - dw) / 2.0, (box_h - dh) / 2.0);
            // This cell's rect in box coordinates.
            let cx0 = pc.img_col as f32 * space.cw;
            let cy0 = pc.row as f32 * space.ch;
            let ix0 = (cx0).max(dx);
            let iy0 = (cy0).max(dy);
            let ix1 = (cx0 + space.cw).min(dx + dw);
            let iy1 = (cy0 + space.ch).min(dy + dh);
            if ix1 <= ix0 || iy1 <= iy0 {
                continue;
            }
            // Map to atlas texels.
            let tx = uv[0] + (ix0 - dx) / dw * uv[2];
            let ty = uv[1] + (iy0 - dy) / dh * uv[3];
            let tw = (ix1 - ix0) / dw * uv[2];
            let th = (iy1 - iy0) / dh * uv[3];
            let x = space.x + pc.col as f32 * space.cw + (ix0 - cx0);
            let y = space.y + r as f32 * space.ch + (iy0 - cy0);
            out.push(image_inst(
                [x, y, ix1 - ix0, iy1 - iy0],
                [tx, ty, tw, th],
                space.clip,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn img(w: u32, h: u32) -> ImageData {
        ImageData {
            width: w,
            height: h,
            rgba: Arc::from(vec![200u8; (w * h * 4) as usize]),
        }
    }

    #[test]
    fn covered_follows_kitty_sizing() {
        let px = (8, 15);
        // Natural size (no c=/r=): 64 px tall in 15 px cells is 5 rows, 64 of 75 px covered.
        let (fx, fy) = covered((96, 64), (12, 5), (0, 0), px);
        assert_eq!(fx, 1.0);
        assert!((fy - 64.0 / 75.0).abs() < 1e-6);
        // With an in-cell offset the box grows by it.
        let (fx, _) = covered((10, 10), (2, 1), (4, 0), px);
        assert!((fx - 14.0 / 16.0).abs() < 1e-6);
        // c=10 alone: 80 px wide, 40 px tall at 2:1, rows derived = 3 (45 px).
        let (fx, fy) = covered((200, 100), (10, 3), (0, 0), px);
        assert_eq!(fx, 1.0);
        assert!((fy - 40.0 / 45.0).abs() < 1e-6);
        // r=4 alone: 60 px tall, 120 px wide, cols derived = 15.
        let (fx, fy) = covered((200, 100), (15, 4), (0, 0), px);
        assert_eq!((fx, fy), (1.0, 1.0));
        let (fx, fy) = covered((100, 200), (4, 4), (0, 0), px);
        assert!((fx - 30.0 / 32.0).abs() < 1e-6, "{fx}");
        assert_eq!(fy, 1.0);
        // c= and r= both given, not what the aspect gives: stretched over the box.
        assert_eq!(covered((10, 10), (20, 2), (0, 0), px), (1.0, 1.0));
    }

    #[test]
    fn cache_hit_and_new_generation() {
        let mut a = ImageAtlas::new(256, 1024);
        let i = img(10, 10);
        let (uv, s) = a.get(1, 1, &i).unwrap();
        assert_eq!(s, 1.0);
        assert_eq!(a.take_uploads().len(), 1);
        assert_eq!(a.get(1, 1, &i).unwrap().0, uv);
        assert!(a.take_uploads().is_empty());
        a.get(1, 2, &i).unwrap();
        assert_eq!(a.take_uploads().len(), 1);
    }

    #[test]
    fn big_images_are_downscaled() {
        let mut a = ImageAtlas::new(256, 4096);
        let i = img(4096, 1024);
        let (uv, s) = a.get(1, 1, &i).unwrap();
        assert_eq!(uv[2], 2048.0);
        assert_eq!(uv[3], 512.0);
        assert!((s - 0.5).abs() < 1e-6);
        let up = a.take_uploads();
        assert_eq!(up[0].data.len(), 2048 * 512 * 4);
        assert_eq!(up[0].data[0], 200);
    }

    #[test]
    fn same_size_generation_reuses_the_slot() {
        let mut a = ImageAtlas::new(64, 64);
        let (uv, _) = a.get(1, 1, &img(40, 40)).unwrap();
        a.take_uploads();
        let g = a.generation;
        // A thousand animation frames: one slot, one upload each, no reset.
        for gen_ in 2..1000 {
            assert_eq!(a.get(1, gen_, &img(40, 40)).unwrap().0, uv);
            let up = a.take_uploads();
            assert_eq!(
                (up.len(), up[0].x, up[0].y),
                (1, uv[0] as u32, uv[1] as u32)
            );
        }
        assert_eq!(a.generation, g);
    }

    #[test]
    fn full_atlas_starts_over() {
        let mut a = ImageAtlas::new(64, 64);
        a.get(1, 1, &img(40, 40)).unwrap();
        let g = a.generation;
        a.get(2, 1, &img(40, 40)).unwrap();
        assert_eq!(a.generation, g + 1);
    }
}

#[cfg(test)]
mod render_tests;
