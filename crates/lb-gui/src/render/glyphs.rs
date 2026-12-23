//! Glyph cache: rasterize once, pack into the alpha or colour atlas, hand out texel rects.

use std::collections::HashMap;

use super::atlas::{Alloc, Packer, Slot};
use super::boxdraw;
use super::text::{Fit, Fonts, Grid, Raster, ShapedCluster, Style, UiWeight};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphEntry {
    /// Texel rect x, y, w, h.
    pub uv: [f32; 4],
    /// Offset from the pen position: x right, y up from the baseline.
    pub left: f32,
    pub top: f32,
    pub color: bool,
}

/// Horizontal subpixel positions per pixel for UI (proportional) text.
pub const SUBPIXEL_BINS: u8 = 4;

/// Split a fractional pen into the whole pixel to draw at and the subpixel bin (0..BINS) the
/// glyph is rasterized for. A fraction that rounds up to a full pixel moves to the next one.
pub fn subpixel_bin(pen_x: f32) -> (f32, u8) {
    let x = pen_x.floor();
    let b = ((pen_x - x) * SUBPIXEL_BINS as f32).round() as u8;
    if b >= SUBPIXEL_BINS {
        (x + 1.0, 0)
    } else {
        (x, b)
    }
}

pub struct Upload {
    pub color: bool,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

/// Monospace UI glyph variant: size bits, bold, two cells.
type MonoKey = (u32, bool, bool);

type ShapedKey = (usize, Style, u32, Fit, Vec<(u16, i32, i32)>);

pub struct GlyphCache {
    pub fonts: Fonts,
    mask: Packer,
    color: Packer,
    cells: HashMap<(char, Style, bool), Option<GlyphEntry>>,
    clusters: HashMap<String, Vec<(Style, bool, Option<GlyphEntry>)>>,
    cluster_key: String,
    /// (face, glyph, style, cells, size bits).
    ligatures: HashMap<(usize, u16, Style, u32, u32), Option<GlyphEntry>>,
    /// Shaped complex-script clusters (text/complex.rs): face, style, cells, fit, then the
    /// glyph ids with their positions in quarter pixels.
    shaped: HashMap<ShapedKey, Option<GlyphEntry>>,
    ui: HashMap<(u32, u16, u32, u8), Option<GlyphEntry>>,
    /// Monospace UI text at sizes other than the panes': single characters, then sequences.
    mono_chars: HashMap<(char, MonoKey), Option<GlyphEntry>>,
    mono_seqs: HashMap<MonoKey, HashMap<String, Option<GlyphEntry>>>,
    /// Grids of the monospace UI sizes in use (size bits, grid).
    grids: Vec<(u32, Grid)>,
    /// Draw programming ligatures in monospace UI text too (the panes' setting).
    pub ui_ligatures: bool,
    uploads: Vec<Upload>,
    mask_grow: Option<u32>,
    color_grow: Option<u32>,
    /// Bumped when the atlases were cleared: every cached GlyphEntry held elsewhere is stale.
    pub generation: u64,
}

impl GlyphCache {
    pub fn new(fonts: Fonts, mask: u32, mask_max: u32, color: u32, color_max: u32) -> GlyphCache {
        GlyphCache {
            fonts,
            mask: Packer::new(mask, mask_max),
            color: Packer::new(color, color_max),
            cells: HashMap::new(),
            clusters: HashMap::new(),
            cluster_key: String::new(),
            ligatures: HashMap::new(),
            shaped: HashMap::new(),
            ui: HashMap::new(),
            mono_chars: HashMap::new(),
            mono_seqs: HashMap::new(),
            grids: Vec::new(),
            ui_ligatures: false,
            uploads: Vec::new(),
            mask_grow: None,
            color_grow: None,
            generation: 0,
        }
    }

    pub fn mask_size(&self) -> u32 {
        self.mask.size()
    }
    pub fn color_size(&self) -> u32 {
        self.color.size()
    }
    pub fn take_mask_grow(&mut self) -> Option<u32> {
        self.mask_grow.take()
    }
    pub fn take_color_grow(&mut self) -> Option<u32> {
        self.color_grow.take()
    }
    pub fn take_uploads(&mut self) -> Vec<Upload> {
        std::mem::take(&mut self.uploads)
    }

    /// Drop every cached glyph (font change, or the atlas is full).
    pub fn clear(&mut self) {
        self.cells.clear();
        self.clusters.clear();
        self.ligatures.clear();
        self.shaped.clear();
        self.ui.clear();
        self.mono_chars.clear();
        self.mono_seqs.clear();
        self.grids.clear();
        self.mask.clear();
        self.color.clear();
        self.uploads.clear();
        self.generation += 1;
    }

    fn place(&mut self, r: Raster) -> Option<GlyphEntry> {
        if r.w == 0 || r.h == 0 {
            return None;
        }
        let packer = if r.color {
            &mut self.color
        } else {
            &mut self.mask
        };
        let slot: Slot = loop {
            match packer.alloc(r.w, r.h) {
                Alloc::Ok(s) => break s,
                Alloc::Grow(n) => {
                    packer.grow(n);
                    if r.color {
                        self.color_grow = Some(n);
                    } else {
                        self.mask_grow = Some(n);
                    }
                }
                Alloc::Full => {
                    // Start over; callers notice the generation bump and rebuild.
                    self.clear();
                    let packer = if r.color {
                        &mut self.color
                    } else {
                        &mut self.mask
                    };
                    match packer.alloc(r.w, r.h) {
                        Alloc::Ok(s) => break s,
                        _ => return None,
                    }
                }
            }
        };
        let e = GlyphEntry {
            uv: [slot.x as f32, slot.y as f32, r.w as f32, r.h as f32],
            left: r.left as f32,
            top: r.top as f32,
            color: r.color,
        };
        self.uploads.push(Upload {
            color: r.color,
            x: slot.x,
            y: slot.y,
            w: r.w,
            h: r.h,
            data: r.data,
        });
        Some(e)
    }

    /// Glyph for one terminal cell character. `wide` = occupies two cells.
    pub fn cell(&mut self, c: char, style: Style, wide: bool) -> Option<GlyphEntry> {
        if let Some(e) = self.cells.get(&(c, style, wide)) {
            return *e;
        }
        let cm = self.fonts.cell;
        let e = if boxdraw::handles(c) {
            let w = cm.w as u32 * if wide { 2 } else { 1 };
            let h = cm.h as u32;
            boxdraw::rasterize(c, w, h, self.fonts.line_px()).and_then(|data| {
                // Box glyphs fill the cell exactly: top-left at the cell origin.
                self.place(Raster {
                    left: 0,
                    top: cm.baseline as i32,
                    w,
                    h,
                    color: false,
                    data,
                })
            })
        } else {
            match self.fonts.resolve(c, style) {
                Some((face, g)) => {
                    let grid = self.fonts.grid();
                    let cells = if wide { 2 } else { 1 };
                    let r = self.fonts.raster_cell(face, g, style, cells, &grid);
                    r.and_then(|r| self.place(r))
                }
                None => None,
            }
        };
        self.cells.insert((c, style, wide), e);
        e
    }

    /// Glyph for a grapheme cluster (`base` + `zerowidth` combining marks, variation selectors,
    /// skin-tone modifiers, flags, or ZWJ emoji sequences), shaped and rasterized into a single
    /// atlas entry. Falls back to `cell(base, style, wide)` if shaping fails.
    pub fn cluster(
        &mut self,
        base: char,
        zerowidth: &[char],
        style: Style,
        wide: bool,
    ) -> Option<GlyphEntry> {
        if zerowidth.is_empty() {
            return self.cell(base, style, wide);
        }
        let mut key = std::mem::take(&mut self.cluster_key);
        key.clear();
        key.push(base);
        for &z in zerowidth {
            key.push(z);
        }
        if let Some(variants) = self.clusters.get(key.as_str())
            && let Some(&(_, _, e)) = variants.iter().find(|&&(s, w, _)| s == style && w == wide)
        {
            self.cluster_key = key;
            return e;
        }
        let cells = if wide { 2 } else { 1 };
        let grid = self.fonts.grid();
        let e = self
            .fonts
            .raster_cluster(base, zerowidth, style, cells, &grid)
            .and_then(|r| self.place(r))
            .or_else(|| self.cell(base, style, wide));
        let owned = key.clone();
        self.cluster_key = key;
        let variants = self.clusters.entry(owned).or_default();
        if let Some(slot) = variants
            .iter_mut()
            .find(|(s, w, _)| *s == style && *w == wide)
        {
            slot.2 = e;
        } else {
            variants.push((style, wide, e));
        }
        e
    }

    /// Glyph for a ligature spanning `cells` cells, keyed separately from per-char glyphs.
    /// Rasterized with the same metrics and baseline as `cell`, with width = `cells * cell.w`
    /// (wider only if the glyph overhangs its cell span).
    pub fn ligature(
        &mut self,
        face: usize,
        glyph: u16,
        style: Style,
        cells: u32,
    ) -> Option<GlyphEntry> {
        let grid = self.fonts.grid();
        self.ligature_at(face, glyph, style, cells, &grid)
    }

    /// [`ligature`](Self::ligature) at the size of `grid`.
    pub fn ligature_at(
        &mut self,
        face: usize,
        glyph: u16,
        style: Style,
        cells: u32,
        grid: &Grid,
    ) -> Option<GlyphEntry> {
        let key = (face, glyph, style, cells, grid.size.to_bits());
        if let Some(e) = self.ligatures.get(&key) {
            return *e;
        }
        let e = self
            .fonts
            .raster_ligature(face, glyph, style, cells, grid)
            .and_then(|r| self.place(r));
        self.ligatures.insert(key, e);
        e
    }

    /// Glyph for one shaped complex-script cluster (Arabic letter in its joining form, a
    /// Devanagari conjunct, a Thai syllable) fitted into `cells` cells, keyed by its glyphs.
    pub fn shaped(
        &mut self,
        face: usize,
        cl: &ShapedCluster,
        style: Style,
        cells: u32,
        fit: Fit,
    ) -> Option<GlyphEntry> {
        let q = |v: f32| (v * 4.0).round() as i32;
        let glyphs: Vec<(u16, i32, i32)> = cl
            .glyphs
            .iter()
            .map(|&(id, x, y)| (id, q(x), q(y)))
            .chain(std::iter::once((
                0,
                q(cl.advance),
                i32::from(cl.join_left) | i32::from(cl.join_right) << 1,
            )))
            .collect();
        let key = (face, style, cells, fit, glyphs);
        if let Some(e) = self.shaped.get(&key) {
            return *e;
        }
        let e = self
            .fonts
            .raster_shaped(face, cl, style, cells, fit)
            .and_then(|r| self.place(r));
        self.shaped.insert(key, e);
        e
    }

    /// The cell grid of monospace UI text at `size` physical px (kept per size; the UI uses a
    /// handful).
    pub fn mono_grid(&mut self, size: f32) -> Grid {
        let k = size.to_bits();
        if let Some((_, g)) = self.grids.iter().find(|(s, _)| *s == k) {
            return *g;
        }
        let g = self.fonts.grid_at(size);
        if self.grids.len() >= 16 {
            self.grids.clear();
        }
        self.grids.push((k, g));
        g
    }

    /// Glyph for one cluster of monospace UI text (`render::mono`) on `grid`. At the panes' own
    /// size this is the panes' glyph, from the same cache entry.
    pub fn mono(
        &mut self,
        cluster: &str,
        cells: usize,
        bold: bool,
        grid: &Grid,
    ) -> Option<GlyphEntry> {
        let mut it = cluster.chars();
        let base = it.next()?;
        let single = it.next().is_none();
        let wide = cells >= 2;
        if single && grid.size == self.fonts.size {
            if base.is_whitespace() || base.is_control() {
                return None;
            }
            let style = Style {
                bold,
                italic: false,
            };
            return self.cell(base, style, wide);
        }
        let key: MonoKey = (grid.size.to_bits(), bold, wide);
        let hit = if single {
            self.mono_chars.get(&(base, key))
        } else {
            self.mono_seqs.get(&key).and_then(|m| m.get(cluster))
        };
        if let Some(e) = hit {
            return *e;
        }
        let e = self
            .fonts
            .raster_mono(cluster, cells as u32, bold, grid)
            .and_then(|r| self.place(r));
        if single {
            self.mono_chars.insert((base, key), e);
        } else {
            self.mono_seqs
                .entry(key)
                .or_default()
                .insert(cluster.to_owned(), e);
        }
        e
    }

    /// UI glyph for `c` at `size` physical px, rasterized at a whole-pixel pen. Returns
    /// (entry, advance).
    #[cfg(test)]
    pub fn ui(&mut self, c: char, weight: UiWeight, size: f32) -> (Option<GlyphEntry>, f32) {
        let (e, adv, _) = self.ui_at(c, weight, size, 0.0);
        (e, adv)
    }

    /// UI glyph for `c` with its pen at `pen_x` (physical px, fractional): proportional text
    /// keeps its true advances instead of snapping every glyph to a whole pixel. The pen's
    /// fraction is quantized to [`SUBPIXEL_BINS`] horizontal positions, each rasterized once.
    /// Returns (entry, advance, x): draw the entry with `Inst::glyph(x, baseline, ..)`.
    pub fn ui_at(
        &mut self,
        c: char,
        weight: UiWeight,
        size: f32,
        pen_x: f32,
    ) -> (Option<GlyphEntry>, f32, f32) {
        let (x, bin) = subpixel_bin(pen_x);
        let Some((face, g)) = self.fonts.ui_glyph(c, weight) else {
            return (None, size * 0.5, x);
        };
        let adv = self.fonts.advance(face, g, size);
        let key = (face as u32, g, (size * 4.0).round() as u32, bin);
        if let Some(e) = self.ui.get(&key) {
            return (*e, adv, x);
        }
        let e = self
            .fonts
            .raster_ui(face, g, size, bin as f32 / SUBPIXEL_BINS as f32)
            .and_then(|r| self.place(r));
        self.ui.insert(key, e);
        (e, adv, x)
    }

    pub fn ui_advance(&mut self, c: char, weight: UiWeight, size: f32) -> f32 {
        match self.fonts.ui_glyph(c, weight) {
            Some((face, g)) => self.fonts.advance(face, g, size),
            None => size * 0.5,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subpixel_bins_quantize_the_pen() {
        assert_eq!(subpixel_bin(10.0), (10.0, 0));
        assert_eq!(subpixel_bin(10.2), (10.0, 1));
        assert_eq!(subpixel_bin(10.5), (10.0, 2));
        assert_eq!(subpixel_bin(10.74), (10.0, 3));
        assert_eq!(subpixel_bin(10.9), (11.0, 0));
        assert_eq!(subpixel_bin(-0.3), (-1.0, 3));
    }

    #[test]
    fn ui_glyphs_are_cached_per_subpixel_bin() {
        let fonts = Fonts::new("Menlo", 14.0, None);
        let mut cache = GlyphCache::new(fonts, 512, 1024, 256, 512);
        let (a0, adv, x0) = cache.ui_at('o', UiWeight::Regular, 13.0, 20.0);
        let (a2, _, x2) = cache.ui_at('o', UiWeight::Regular, 13.0, 20.5);
        let a0 = a0.expect("glyph");
        let a2 = a2.expect("glyph");
        assert!(adv > 0.0);
        assert_eq!((x0, x2), (20.0, 20.0));
        assert_ne!(a0.uv, a2.uv, "half-pixel bin is a separate raster");
        let ups = cache.take_uploads();
        let d0 = &ups
            .iter()
            .find(|u| u.x == a0.uv[0] as u32 && u.y == a0.uv[1] as u32)
            .unwrap()
            .data;
        let d2 = &ups
            .iter()
            .find(|u| u.x == a2.uv[0] as u32 && u.y == a2.uv[1] as u32)
            .unwrap()
            .data;
        assert_ne!(d0, d2, "the raster itself is shifted");
        // Same bin again: cache hit, no upload. `ui` is bin 0.
        assert_eq!(cache.ui_at('o', UiWeight::Regular, 13.0, 31.45).0, Some(a2));
        assert_eq!(cache.ui('o', UiWeight::Regular, 13.0).0, Some(a0));
        assert!(cache.take_uploads().is_empty());
    }

    #[test]
    fn ligature_raster_spans_cells_and_caches_separately() {
        let fonts = Fonts::new("Menlo", 14.0, None);
        let mut cache = GlyphCache::new(fonts, 512, 1024, 256, 512);
        let style = Style {
            bold: false,
            italic: false,
        };
        let (face, gid) = cache.fonts.resolve('=', style).expect("'=' glyph");
        let single = cache.cell('=', style, false).expect("single cell glyph");
        let lig2 = cache
            .ligature(face, gid, style, 2)
            .expect("2-cell ligature");
        let cell_w = cache.fonts.cell.w;

        assert_eq!(lig2.uv[2], cell_w * 2.0);
        assert_eq!(lig2.top, single.top);
        assert_eq!(lig2.color, single.color);
        assert_ne!(lig2.uv, single.uv);

        // Cache hit returns identical entry without queuing another upload.
        let uploads_before = cache.take_uploads().len();
        assert!(uploads_before >= 2);
        let lig2_again = cache
            .ligature(face, gid, style, 2)
            .expect("cached ligature");
        assert_eq!(lig2_again, lig2);
        assert!(cache.take_uploads().is_empty());

        // 3-cell span is keyed separately and gets width = 3 * cell.w.
        let lig3 = cache
            .ligature(face, gid, style, 3)
            .expect("3-cell ligature");
        assert_eq!(lig3.uv[2], cell_w * 3.0);
        assert_ne!(lig3.uv, lig2.uv);

        // Invalid inputs return None.
        assert_eq!(cache.ligature(face, gid, style, 0), None);
        assert_eq!(cache.ligature(face, 0, style, 2), None);

        // clear() drops ligature entries too.
        cache.clear();
        assert!(cache.ligatures.is_empty());
    }

    #[test]
    fn cluster_caches_one_entry_and_handles_emoji_accents_flags() {
        let mut fonts = Fonts::new("Menlo", 28.0, None);
        let has_color = fonts.has_color_face();
        let mut cache = GlyphCache::new(fonts, 1024, 2048, 1024, 2048);
        let style = Style {
            bold: false,
            italic: false,
        };
        let cell_w = cache.fonts.cell.w;

        // Combining acute accent on 'e'.
        let plain_e = cache.cell('e', style, false).expect("plain 'e'");
        let acc_e = cache
            .cluster('e', &['\u{0301}'], style, false)
            .expect("e + U+0301 cluster");
        assert!(!acc_e.color);
        assert!(
            acc_e.top > plain_e.top,
            "expected accent above 'e' (acc_e.top={} > plain_e.top={})",
            acc_e.top,
            plain_e.top
        );
        assert_ne!(acc_e.uv, plain_e.uv);

        let uploads = cache.take_uploads();
        let acc_up = uploads
            .iter()
            .find(|u| !u.color && u.x == acc_e.uv[0] as u32 && u.y == acc_e.uv[1] as u32)
            .expect("accent upload");
        let plain_up = uploads
            .iter()
            .find(|u| !u.color && u.x == plain_e.uv[0] as u32 && u.y == plain_e.uv[1] as u32)
            .expect("plain 'e' upload");
        assert_ne!(acc_up.data, plain_up.data);

        // Cache hit returns identical uv and queues zero uploads.
        let acc_e_hit = cache
            .cluster('e', &['\u{0301}'], style, false)
            .expect("cached e + U+0301");
        assert_eq!(acc_e_hit, acc_e);
        assert!(cache.take_uploads().is_empty());

        // Different style/width is keyed separately.
        let bold = Style {
            bold: true,
            italic: false,
        };
        let acc_e_bold = cache
            .cluster('e', &['\u{0301}'], bold, false)
            .expect("bold e + U+0301");
        assert_ne!(acc_e_bold.uv, acc_e.uv);

        // Empty zerowidth delegates to cell().
        let empty_zw = cache.cluster('e', &[], style, false).expect("empty zw");
        assert_eq!(empty_zw, plain_e);

        if has_color {
            let man = cache.cell('👨', style, true).expect("man alone");
            let zwj = ['\u{200d}', '👩', '\u{200d}', '👧'];
            let fam = cache
                .cluster('👨', &zwj, style, true)
                .expect("family ZWJ cluster");
            assert!(fam.color);
            assert_ne!(fam.uv, man.uv);
            assert!(
                fam.uv[2] >= cell_w * 1.4 && fam.uv[2] <= cell_w * 2.2,
                "expected family width ~2 cells, got {} (cell_w={cell_w})",
                fam.uv[2]
            );
            let emoji_uploads = cache.take_uploads();
            let fam_up = emoji_uploads
                .iter()
                .find(|u| u.color && u.x == fam.uv[0] as u32 && u.y == fam.uv[1] as u32)
                .expect("family upload");
            let man_up = emoji_uploads
                .iter()
                .find(|u| u.color && u.x == man.uv[0] as u32 && u.y == man.uv[1] as u32)
                .expect("man upload");
            assert_ne!(fam_up.data, man_up.data);

            // Cache hit for family emoji returns same uv with no upload.
            let fam_hit = cache
                .cluster('👨', &zwj, style, true)
                .expect("cached family ZWJ");
            assert_eq!(fam_hit.uv, fam.uv);
            assert!(cache.take_uploads().is_empty());

            // Flag 🇰🇷 gives one colour entry and caches.
            let kr = cache
                .cluster('\u{1f1f0}', &['\u{1f1f7}'], style, true)
                .expect("KR flag");
            assert!(kr.color);
            assert!(kr.uv[2] > 0.0 && kr.uv[3] > 0.0);
            let kr_hit = cache
                .cluster('\u{1f1f0}', &['\u{1f1f7}'], style, true)
                .expect("cached KR flag");
            assert_eq!(kr_hit.uv, kr.uv);
        } else {
            eprintln!("skipping emoji assertions: no colour emoji font installed");
        }

        // clear() drops clusters.
        cache.clear();
        assert!(cache.clusters.is_empty());
    }
}
