//! Fonts, fallback and glyph rasterization (swash). No shaping on the terminal path: one cell,
//! one glyph, cached by (char, style). UI text runs use the system UI font with per-glyph
//! advances.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use swash::scale::image::Content;
use swash::scale::{Render, ScaleContext, Source, StrikeWith};
use swash::zeno::{Format, Transform, Vector};
use swash::{CacheKey, FontRef};

/// Bytes of a font file: memory-mapped, so unused tables never touch RAM.
#[derive(Clone)]
pub struct FontData(Arc<memmap2::Mmap>);

impl AsRef<[u8]> for FontData {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

pub struct Face {
    data: FontData,
    offset: u32,
    key: CacheKey,
    /// Variation coordinates (normalized) for variable fonts, e.g. SF weight.
    coords: Vec<i16>,
    /// Variation settings to hand the scaler.
    vars: Vec<(swash::Tag, f32)>,
    pub color: bool,
}

impl Face {
    pub fn font(&self) -> FontRef<'_> {
        FontRef {
            data: self.data.as_ref(),
            offset: self.offset,
            key: self.key,
        }
    }
}

fn map_file(path: &Path) -> Option<FontData> {
    let f = std::fs::File::open(path).ok()?;
    // SAFETY: font files are read-only system/user files; we never write through the map. If a
    // file is truncated while mapped, reads could fault, which is the same trust model every
    // font stack (CoreText, fontconfig users) accepts.
    let m = unsafe { memmap2::Mmap::map(&f) }.ok()?;
    Some(FontData(Arc::new(m)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UiWeight {
    Regular,
    Medium,
    Bold,
}

/// A rasterized glyph image, before it goes into an atlas.
pub struct Raster {
    pub left: i32,
    pub top: i32,
    pub w: u32,
    pub h: u32,
    pub color: bool,
    /// Alpha (1 byte/px) or RGBA premultiplied (4 bytes/px).
    pub data: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellMetrics {
    pub w: f32,
    pub h: f32,
    /// Baseline from the top of the cell.
    pub baseline: f32,
    pub underline_pos: f32,
    pub underline_thick: f32,
    pub strike_pos: f32,
}

/// Known macOS fallback files, tried in order before the full system database.
#[cfg(target_os = "macos")]
const FALLBACK_FILES: &[&str] = &[
    "/System/Library/Fonts/Menlo.ttc",
    "/System/Library/Fonts/AppleSDGothicNeo.ttc",
    "/System/Library/Fonts/Apple Color Emoji.ttc",
    "/System/Library/Fonts/Hiragino Sans GB.ttc",
    "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
    "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
    "/System/Library/Fonts/Apple Symbols.ttf",
    "/System/Library/Fonts/SFNS.ttf",
];
#[cfg(not(target_os = "macos"))]
const FALLBACK_FILES: &[&str] = &[];

#[cfg(target_os = "macos")]
const UI_FONT: &[&str] = &[
    "/System/Library/Fonts/SFNS.ttf",
    "/System/Library/Fonts/Helvetica.ttc",
];
#[cfg(not(target_os = "macos"))]
const UI_FONT: &[&str] = &[];

const DEFAULT_MONO: &[&str] = &[
    "JetBrains Mono",
    "SF Mono",
    "Menlo",
    "DejaVu Sans Mono",
    "Consolas",
    "monospace",
];

pub struct Fonts {
    pub faces: Vec<Face>,
    /// regular, bold, italic, bold italic; plus whether bold/italic must be synthesized.
    mono: [(usize, bool, bool); 4],
    fallback: Vec<usize>,
    ui: [Option<usize>; 3],
    db: Option<Arc<fontdb::Database>>,
    /// Faces from the full system DB already tried (by path+index), to avoid reloading.
    tried: HashMap<(PathBuf, u32), Option<usize>>,
    char_face: HashMap<(char, Style), Option<(usize, u16)>>,
    ui_glyph: HashMap<(char, UiWeight), Option<(usize, u16)>>,
    ctx: ScaleContext,
    pub size: f32,
    pub cell: CellMetrics,
    pub family: String,
}

/// Load the full system font database (slow: tens of ms; do it off the main thread).
pub fn system_db() -> Arc<fontdb::Database> {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    Arc::new(db)
}

fn style_index(s: Style) -> usize {
    (s.bold as usize) | ((s.italic as usize) << 1)
}

impl Fonts {
    /// Fast path: no system scan. Uses the requested family when its file can be found cheaply
    /// (db given), else Menlo. `size` is in physical pixels.
    pub fn new(family: &str, size: f32, db: Option<Arc<fontdb::Database>>) -> Fonts {
        let mut f = Fonts {
            faces: Vec::new(),
            mono: [(0, false, false); 4],
            fallback: Vec::new(),
            ui: [None; 3],
            db,
            tried: HashMap::new(),
            char_face: HashMap::new(),
            ui_glyph: HashMap::new(),
            ctx: ScaleContext::new(),
            size,
            cell: CellMetrics {
                w: 8.0,
                h: 16.0,
                baseline: 12.0,
                underline_pos: 14.0,
                underline_thick: 1.0,
                strike_pos: 8.0,
            },
            family: family.to_string(),
        };
        f.load_mono(family);
        for p in FALLBACK_FILES {
            if let Some(i) = f.load_path(Path::new(p), 0, &[]) {
                f.fallback.push(i);
            }
        }
        f.load_ui();
        f.compute_metrics();
        f
    }

    fn load_path(&mut self, path: &Path, index: u32, vars: &[(&str, f32)]) -> Option<usize> {
        let data = map_file(path)?;
        let font = FontRef::from_index(data.as_ref(), index as usize)?;
        let (offset, key) = (font.offset, font.key);
        let settings: Vec<(swash::Tag, f32)> = vars
            .iter()
            .map(|(t, v)| (swash::tag_from_str_lossy(t), *v))
            .collect();
        let coords: Vec<i16> = if settings.is_empty() {
            Vec::new()
        } else {
            font.variations()
                .normalized_coords(settings.iter().copied())
                .collect()
        };
        let color = font.table(swash::tag_from_bytes(b"sbix")).is_some()
            || font.table(swash::tag_from_bytes(b"CBDT")).is_some()
            || font.table(swash::tag_from_bytes(b"COLR")).is_some();
        self.faces.push(Face {
            data,
            offset,
            key,
            coords,
            vars: settings,
            color,
        });
        Some(self.faces.len() - 1)
    }

    fn load_mono(&mut self, family: &str) {
        let mut fams: Vec<&str> = vec![family];
        fams.extend_from_slice(DEFAULT_MONO);
        if let Some(db) = self.db.clone() {
            for fam in fams {
                let fams_q = [fontdb::Family::Name(fam)];
                let q = |bold: bool, italic: bool| fontdb::Query {
                    families: &fams_q,
                    weight: if bold {
                        fontdb::Weight::BOLD
                    } else {
                        fontdb::Weight::NORMAL
                    },
                    stretch: fontdb::Stretch::Normal,
                    style: if italic {
                        fontdb::Style::Italic
                    } else {
                        fontdb::Style::Normal
                    },
                };
                let Some(rid) = db.query(&q(false, false)) else {
                    continue;
                };
                let Some(reg) = self.load_db_face(&db, rid) else {
                    continue;
                };
                // Only accept exact-family matches for the styled variants.
                for (si, (b, i)) in [(false, false), (true, false), (false, true), (true, true)]
                    .into_iter()
                    .enumerate()
                {
                    if si == 0 {
                        self.mono[0] = (reg, false, false);
                        continue;
                    }
                    let found = db.query(&q(b, i)).and_then(|id| {
                        let info = db.face(id)?;
                        let ok_w = !b || info.weight.0 >= 600;
                        let ok_s = !i || info.style != fontdb::Style::Normal;
                        if ok_w && ok_s && id != rid {
                            self.load_db_face(&db, id)
                        } else {
                            None
                        }
                    });
                    self.mono[si] = match found {
                        Some(ix) => (ix, false, false),
                        None => (reg, b, i),
                    };
                }
                self.family = fam.to_string();
                return;
            }
        }
        // No database yet: Menlo by path (regular, bold, italic, bold italic are faces 0..3).
        #[cfg(target_os = "macos")]
        {
            let p = Path::new("/System/Library/Fonts/Menlo.ttc");
            let mut idx = [None; 4];
            for (si, fi) in [0u32, 1, 2, 3].into_iter().enumerate() {
                idx[si] = self.load_path(p, fi, &[]);
            }
            if let Some(r) = idx[0] {
                for si in 0..4 {
                    self.mono[si] = match idx[si] {
                        Some(i) => (i, false, false),
                        None => (r, si & 1 == 1, si & 2 == 2),
                    };
                }
                self.family = "Menlo".into();
            }
        }
    }

    fn load_db_face(&mut self, db: &fontdb::Database, id: fontdb::ID) -> Option<usize> {
        let info = db.face(id)?;
        let path = match &info.source {
            fontdb::Source::File(p) => p.clone(),
            fontdb::Source::SharedFile(p, _) => p.clone(),
            fontdb::Source::Binary(_) => return None,
        };
        let key = (path.clone(), info.index);
        if let Some(r) = self.tried.get(&key) {
            return *r;
        }
        let r = self.load_path(&path, info.index, &[]);
        self.tried.insert(key, r);
        r
    }

    fn load_ui(&mut self) {
        for p in UI_FONT {
            let path = Path::new(p);
            if !path.exists() {
                continue;
            }
            let r = self.load_path(path, 0, &[("wght", 400.0), ("opsz", 13.0)]);
            let m = self.load_path(path, 0, &[("wght", 510.0), ("opsz", 13.0)]);
            let b = self.load_path(path, 0, &[("wght", 650.0), ("opsz", 13.0)]);
            if r.is_some() {
                self.ui = [r, m.or(r), b.or(r)];
                return;
            }
        }
        // Fall back to the mono font for UI text.
        let r = Some(self.mono[0].0);
        self.ui = [r, r, Some(self.mono[1].0)];
    }

    /// Install the full system database (after the first frame) and re-resolve the configured family.
    pub fn set_db(&mut self, db: Arc<fontdb::Database>) {
        self.db = Some(db);
        let fam = self.family.clone();
        self.reload(&fam, self.size);
    }

    /// Change family or size. Clears caches; the caller must clear its atlas.
    pub fn reload(&mut self, family: &str, size: f32) {
        let db = self.db.clone();
        *self = Fonts::new(family, size, db);
    }

    fn compute_metrics(&mut self) {
        let face = &self.faces.get(self.mono[0].0);
        let Some(face) = face else { return };
        let font = face.font();
        let m = font.metrics(&face.coords).scale(self.size);
        let gm = font.glyph_metrics(&face.coords).scale(self.size);
        let zero = font.charmap().map('0');
        let mut w = gm.advance_width(zero);
        if w <= 0.0 {
            w = m.average_width.max(self.size * 0.6);
        }
        let w = w.round().max(1.0);
        let h = (m.ascent + m.descent + m.leading).round().max(1.0);
        let pad = ((h - (m.ascent + m.descent)) / 2.0).max(0.0);
        let baseline = (m.ascent + pad).round();
        let thick = (self.size / 14.0).round().max(1.0);
        let up = (baseline - m.underline_offset).round();
        let underline_pos = up.clamp(baseline + 1.0, h - thick);
        self.cell = CellMetrics {
            w,
            h,
            baseline,
            underline_pos,
            underline_thick: thick,
            strike_pos: (baseline - m.x_height / 2.0).round(),
        };
    }

    /// Thickness of procedural lines (box drawing).
    pub fn line_px(&self) -> u32 {
        (self.size / 14.0).round().max(1.0) as u32
    }

    fn face_has(&self, i: usize, c: char) -> u16 {
        self.faces
            .get(i)
            .map(|f| f.font().charmap().map(c))
            .unwrap_or(0)
    }

    /// Which face renders `c` in `style`: (face, glyph id). None = no font has it.
    pub fn resolve(&mut self, c: char, style: Style) -> Option<(usize, u16)> {
        if let Some(r) = self.char_face.get(&(c, style)) {
            return *r;
        }
        let (mi, _, _) = self.mono[style_index(style)];
        let mut r = None;
        let g = self.face_has(mi, c);
        if g != 0 {
            r = Some((mi, g));
        }
        if r.is_none() {
            for &fi in &self.fallback {
                let g = self.face_has(fi, c);
                if g != 0 {
                    r = Some((fi, g));
                    break;
                }
            }
        }
        if r.is_none() {
            r = self.search_db(c);
        }
        self.char_face.insert((c, style), r);
        r
    }

    /// Last resort: walk the system database for any face with this char. Each face is loaded
    /// once; the result is cached per char.
    fn search_db(&mut self, c: char) -> Option<(usize, u16)> {
        let db = self.db.clone()?;
        // Only consider each file once; loading is lazy (mmap), cheap after the first time.
        for info in db.faces() {
            let path = match &info.source {
                fontdb::Source::File(p) | fontdb::Source::SharedFile(p, _) => p.clone(),
                fontdb::Source::Binary(_) => continue,
            };
            let key = (path.clone(), info.index);
            let fi = match self.tried.get(&key) {
                Some(Some(fi)) => *fi,
                Some(None) => continue,
                None => {
                    let r = self.load_path(&path, info.index, &[]);
                    self.tried.insert(key, r);
                    match r {
                        Some(fi) => fi,
                        None => continue,
                    }
                }
            };
            let g = self.face_has(fi, c);
            if g != 0 {
                self.fallback.push(fi);
                return Some((fi, g));
            }
        }
        None
    }

    /// Rasterize a terminal glyph. `cells` = 1 or 2 (wide). Offsets are relative to the cell's
    /// top-left (left) and baseline (top, positive up).
    pub fn raster_cell(
        &mut self,
        face: usize,
        glyph: u16,
        style: Style,
        cells: u32,
    ) -> Option<Raster> {
        let (_, synth_b, synth_i) = self.mono[style_index(style)];
        let is_mono_face = self.mono.iter().any(|m| m.0 == face);
        let size = self.size;
        let cell = self.cell;
        let f = self.faces.get(face)?;
        let font = f.font();
        let color = f.color;
        let mut size_px = size;
        if color {
            // Fit emoji into the cell height (and width of `cells`).
            size_px = (cell.h * 0.92).min(cell.w * cells as f32 * 0.92);
        }
        let mut scaler = self
            .ctx
            .builder(font)
            .size(size_px)
            .hint(false)
            .normalized_coords(&f.coords)
            .build();
        let mut render = Render::new(&[
            Source::ColorBitmap(StrikeWith::BestFit),
            Source::ColorOutline(0),
            Source::Outline,
        ]);
        render.format(Format::Alpha);
        let bold = style.bold && (synth_b || !is_mono_face);
        let italic = style.italic && (synth_i || !is_mono_face);
        if bold && !color {
            render.embolden((size / 24.0).max(0.5));
        }
        if italic && !color {
            render.transform(Some(Transform::skew(
                swash::zeno::Angle::from_degrees(12.0),
                swash::zeno::Angle::ZERO,
            )));
        }
        render.offset(Vector::new(0.0, 0.0));
        let img = render.render(&mut scaler, glyph)?;
        let p = img.placement;
        let mut r = Raster {
            left: p.left,
            top: p.top,
            w: p.width,
            h: p.height,
            color: false,
            data: img.data,
        };
        let adv = font
            .glyph_metrics(&f.coords)
            .scale(size_px)
            .advance_width(glyph);
        match img.content {
            Content::Mask if cells == 2 && adv > 0.0 => {
                // Centre wide (CJK) glyphs in their two cells.
                r.left += ((cell.w * 2.0 - adv) / 2.0).round() as i32;
            }
            Content::Mask => {}
            Content::SubpixelMask => {
                // Collapse RGBA subpixel to alpha.
                r.data = r
                    .data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|c| c[0].max(c[1]).max(c[2]))
                    .collect();
            }
            Content::Color => {
                r.color = true;
                // swash gives straight alpha; premultiply. Scale bitmaps that came out at a strike size.
                for px in r.data.as_chunks_mut::<4>().0 {
                    let a = px[3] as u32;
                    px[0] = (px[0] as u32 * a / 255) as u8;
                    px[1] = (px[1] as u32 * a / 255) as u8;
                    px[2] = (px[2] as u32 * a / 255) as u8;
                }
                let target_h = (cell.h * 0.92).min(cell.w * cells as f32 * 0.92);
                if r.h as f32 > target_h * 1.05 && r.h > 0 {
                    r = scale_rgba(&r, target_h / r.h as f32);
                }
                // Centre in the cell(s), vertically within the line.
                let span = cell.w * cells as f32;
                r.left = ((span - r.w as f32) / 2.0).round() as i32;
                r.top = (cell.baseline - (cell.h - r.h as f32) / 2.0).round() as i32;
            }
        }
        Some(r)
    }

    /// UI text glyph lookup.
    pub fn ui_glyph(&mut self, c: char, weight: UiWeight) -> Option<(usize, u16)> {
        if let Some(r) = self.ui_glyph.get(&(c, weight)) {
            return *r;
        }
        let wi = match weight {
            UiWeight::Regular => 0,
            UiWeight::Medium => 1,
            UiWeight::Bold => 2,
        };
        let mut r = None;
        if let Some(fi) = self.ui[wi] {
            let g = self.face_has(fi, c);
            if g != 0 {
                r = Some((fi, g));
            }
        }
        if r.is_none() {
            r = self.resolve(
                c,
                Style {
                    bold: weight == UiWeight::Bold,
                    italic: false,
                },
            );
        }
        self.ui_glyph.insert((c, weight), r);
        r
    }

    pub fn advance(&self, face: usize, glyph: u16, size: f32) -> f32 {
        self.faces
            .get(face)
            .map(|f| {
                f.font()
                    .glyph_metrics(&f.coords)
                    .scale(size)
                    .advance_width(glyph)
            })
            .unwrap_or(0.0)
    }

    /// (ascent, descent) of the UI font at `size`.
    pub fn ui_metrics(&self, size: f32) -> (f32, f32) {
        let fi = self.ui[0].unwrap_or(self.mono[0].0);
        self.faces
            .get(fi)
            .map(|f| {
                let m = f.font().metrics(&f.coords).scale(size);
                (m.ascent, m.descent)
            })
            .unwrap_or((size * 0.8, size * 0.2))
    }

    pub fn raster_ui(
        &mut self,
        face: usize,
        glyph: u16,
        size: f32,
        subpx_x: f32,
    ) -> Option<Raster> {
        let f = self.faces.get(face)?;
        let font = f.font();
        let mut builder = self.ctx.builder(font).size(size).hint(false);
        if !f.coords.is_empty() {
            builder = builder.normalized_coords(&f.coords);
        }
        let _ = &f.vars;
        let mut scaler = builder.build();
        let mut render = Render::new(&[
            Source::ColorBitmap(StrikeWith::BestFit),
            Source::ColorOutline(0),
            Source::Outline,
        ]);
        render
            .format(Format::Alpha)
            .offset(Vector::new(subpx_x, 0.0));
        let img = render.render(&mut scaler, glyph)?;
        let p = img.placement;
        let color = matches!(img.content, Content::Color);
        let mut data = img.data;
        if matches!(img.content, Content::SubpixelMask) {
            data = data
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| c[0].max(c[1]).max(c[2]))
                .collect();
        }
        if color {
            for px in data.as_chunks_mut::<4>().0 {
                let a = px[3] as u32;
                px[0] = (px[0] as u32 * a / 255) as u8;
                px[1] = (px[1] as u32 * a / 255) as u8;
                px[2] = (px[2] as u32 * a / 255) as u8;
            }
        }
        let mut r = Raster {
            left: p.left,
            top: p.top,
            w: p.width,
            h: p.height,
            color,
            data,
        };
        if color && r.h as f32 > size * 1.2 && r.h > 0 {
            let top = r.top as f32 / r.h as f32;
            r = scale_rgba(&r, size * 1.1 / r.h as f32);
            r.top = (top * r.h as f32).round() as i32;
        }
        Some(r)
    }
}

/// Box-filter downscale of a premultiplied RGBA raster.
fn scale_rgba(r: &Raster, s: f32) -> Raster {
    let nw = ((r.w as f32 * s).round() as u32).max(1);
    let nh = ((r.h as f32 * s).round() as u32).max(1);
    let mut out = vec![0u8; (nw * nh * 4) as usize];
    for y in 0..nh {
        let sy0 = (y as f32 / s) as u32;
        let sy1 = (((y + 1) as f32 / s) as u32).clamp(sy0 + 1, r.h);
        for x in 0..nw {
            let sx0 = (x as f32 / s) as u32;
            let sx1 = (((x + 1) as f32 / s) as u32).clamp(sx0 + 1, r.w);
            let mut acc = [0u32; 4];
            let mut n = 0u32;
            for yy in sy0..sy1.min(r.h) {
                for xx in sx0..sx1.min(r.w) {
                    let i = ((yy * r.w + xx) * 4) as usize;
                    for k in 0..4 {
                        acc[k] += r.data[i + k] as u32;
                    }
                    n += 1;
                }
            }
            let o = ((y * nw + x) * 4) as usize;
            for k in 0..4 {
                out[o + k] = (acc[k] / n.max(1)) as u8;
            }
        }
    }
    Raster {
        left: (r.left as f32 * s).round() as i32,
        top: (r.top as f32 * s).round() as i32,
        w: nw,
        h: nh,
        color: true,
        data: out,
    }
}
