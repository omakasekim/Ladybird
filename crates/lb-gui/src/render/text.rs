//! Fonts, fallback and glyph rasterization (swash). No shaping on the terminal path: one cell,
//! one glyph, cached by (char, style). UI text runs use the system UI font with per-glyph
//! advances.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use swash::scale::image::Content;
use swash::scale::{Render, ScaleContext, Source, StrikeWith};
use swash::shape::ShapeContext;
use swash::text::cluster::{CharCluster, Parser, Token};
use swash::text::{Codepoint, Script};
use swash::zeno::{Format, Transform, Vector};
use swash::{CacheKey, FontRef};

/// Maximum entries cached in `Fonts::lig_cache` before clearing.
const LIG_CACHE_MAX: usize = 4096;

/// Maximum pixel dimension allowed when compositing a multi-glyph cluster raster.
const MAX_CLUSTER_PX: u32 = 512;

/// True for code points that select emoji/ZWJ/modifier sequences inside a grapheme cluster.
fn is_emoji_modifier(c: char) -> bool {
    matches!(
        c,
        '\u{FE0F}' | '\u{200D}' | '\u{20E3}' | '\u{1F3FB}'..='\u{1F3FF}'
    )
}

fn is_regional_indicator(c: char) -> bool {
    matches!(c, '\u{1F1E6}'..='\u{1F1FF}')
}

/// Should a grapheme cluster `(base, zerowidth)` prefer a colour emoji face?
fn cluster_prefers_color(base: char, zerowidth: &[char]) -> bool {
    if zerowidth.contains(&'\u{FE0F}') {
        return true;
    }
    if zerowidth.contains(&'\u{FE0E}') {
        return false;
    }
    if zerowidth
        .iter()
        .any(|&c| is_emoji_modifier(c) || is_regional_indicator(c))
    {
        return true;
    }
    base > '\u{007F}' && base.properties().is_emoji()
}

/// Default emoji presentation (Emoji_Presentation=Yes), e.g. 😀 ⭐ ⌚: drawn in colour even
/// without U+FE0F. All such code points are East Asian Wide, while text-default emoji
/// (© ↔ ✔) are narrow, so emoji + width 2 tells them apart without another table.
fn default_emoji_presentation(c: char) -> bool {
    c > '\u{007F}'
        && c.properties().is_emoji()
        && unicode_width::UnicodeWidthChar::width(c) == Some(2)
}

fn cluster_script(base: char, zerowidth: &[char]) -> Script {
    let s = base.properties().script();
    if matches!(s, Script::Common | Script::Inherited | Script::Unknown) {
        zerowidth
            .iter()
            .map(|c| c.properties().script())
            .find(|s| !matches!(s, Script::Common | Script::Inherited | Script::Unknown))
            .unwrap_or(Script::Common)
    } else {
        s
    }
}

struct ShapedGlyphPiece {
    left: i32,
    top: i32,
    w: u32,
    h: u32,
    color: bool,
    data: Vec<u8>,
}

fn collapse_subpixel(data: Vec<u8>) -> Vec<u8> {
    data.as_chunks::<4>()
        .0
        .iter()
        .map(|c| c[0].max(c[1]).max(c[2]))
        .collect()
}

fn premultiply_rgba(data: &mut [u8]) {
    for px in data.as_chunks_mut::<4>().0 {
        let a = px[3] as u32;
        px[0] = (px[0] as u32 * a / 255) as u8;
        px[1] = (px[1] as u32 * a / 255) as u8;
        px[2] = (px[2] as u32 * a / 255) as u8;
    }
}

/// Centres a mark without an anchor on its base (`placed[0]`), clear of the base and of the
/// marks placed before it: above for combining class 230, below for 220, else as designed.
fn attach(mark: &mut ShapedGlyphPiece, placed: &[ShapedGlyphPiece], class: u8) {
    let Some(base) = placed.first() else {
        return;
    };
    mark.left = base.left + (base.w as i32 - mark.w as i32) / 2;
    let gap = (mark.h as i32 / 3).max(1);
    for p in placed {
        let (top, bottom) = (p.top, p.top - p.h as i32);
        match class {
            230 => mark.top = mark.top.max(top + gap + mark.h as i32),
            220 => mark.top = mark.top.min(bottom - gap),
            _ => {}
        }
    }
}

/// Composite shaped glyph pieces into a single mask or premultiplied RGBA raster.
fn composite_pieces(pieces: &[ShapedGlyphPiece]) -> Option<Raster> {
    let first = pieces.first()?;
    let mut min_left = first.left;
    let mut max_right = first.left + first.w as i32;
    let mut max_top = first.top;
    let mut min_bottom = first.top - first.h as i32;
    let mut out_color = first.color;
    for p in &pieces[1..] {
        min_left = min_left.min(p.left);
        max_right = max_right.max(p.left + p.w as i32);
        max_top = max_top.max(p.top);
        min_bottom = min_bottom.min(p.top - p.h as i32);
        out_color |= p.color;
    }
    let out_w = (max_right - min_left).max(0) as u32;
    let out_h = (max_top - min_bottom).max(0) as u32;
    if out_w == 0 || out_h == 0 || out_w > MAX_CLUSTER_PX || out_h > MAX_CLUSTER_PX {
        return None;
    }
    if out_color {
        let mut data = vec![0u8; out_w as usize * out_h as usize * 4];
        for p in pieces {
            let dx = (p.left - min_left) as usize;
            let dy = (max_top - p.top) as usize;
            for sy in 0..p.h as usize {
                let dst_row = (dy + sy) * out_w as usize;
                for sx in 0..p.w as usize {
                    let (sr, sg, sb, sa) = if p.color {
                        let si = (sy * p.w as usize + sx) * 4;
                        (
                            p.data[si] as u32,
                            p.data[si + 1] as u32,
                            p.data[si + 2] as u32,
                            p.data[si + 3] as u32,
                        )
                    } else {
                        let a = p.data[sy * p.w as usize + sx] as u32;
                        (a, a, a, a)
                    };
                    if sa == 0 {
                        continue;
                    }
                    let di = (dst_row + dx + sx) * 4;
                    let inv = 255 - sa;
                    data[di] = (sr + (data[di] as u32 * inv + 127) / 255).min(255) as u8;
                    data[di + 1] = (sg + (data[di + 1] as u32 * inv + 127) / 255).min(255) as u8;
                    data[di + 2] = (sb + (data[di + 2] as u32 * inv + 127) / 255).min(255) as u8;
                    data[di + 3] = (sa + (data[di + 3] as u32 * inv + 127) / 255).min(255) as u8;
                }
            }
        }
        Some(Raster {
            left: min_left,
            top: max_top,
            w: out_w,
            h: out_h,
            color: true,
            data,
        })
    } else {
        let mut data = vec![0u8; out_w as usize * out_h as usize];
        for p in pieces {
            let dx = (p.left - min_left) as usize;
            let dy = (max_top - p.top) as usize;
            for sy in 0..p.h as usize {
                let dst_row = (dy + sy) * out_w as usize + dx;
                let src_row = sy * p.w as usize;
                for sx in 0..p.w as usize {
                    let s = p.data[src_row + sx] as u32;
                    if s == 0 {
                        continue;
                    }
                    let d = data[dst_row + sx] as u32;
                    data[dst_row + sx] = (d + s - (d * s + 127) / 255).min(255) as u8;
                }
            }
        }
        Some(Raster {
            left: min_left,
            top: max_top,
            w: out_w,
            h: out_h,
            color: false,
            data,
        })
    }
}

/// A shaped substitution in a run: one glyph covering two or more consecutive characters (a
/// `liga` ligature), or a contextual alternate for one character (`calt`-style ligatures such
/// as Fira Code's or JetBrains Mono's, whose glyphs overhang into their neighbours).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ligature {
    /// Starting char index within the shaped run slice.
    pub start: usize,
    /// Number of consecutive chars/cells covered by this glyph (1 for a contextual alternate).
    pub cells: usize,
    /// Glyph ID in `face`.
    pub glyph: u16,
    /// Index into `Fonts::faces`.
    pub face: usize,
}

/// One `font.features` entry: `"calt"`, `"+ss01"`, `"-liga"`, `"cv05=2"`.
pub fn parse_feature(spec: &str) -> Option<(swash::Tag, u16)> {
    let spec = spec.trim();
    let (name, value) = if let Some(n) = spec.strip_prefix('-') {
        (n, 0)
    } else if let Some((n, v)) = spec.split_once('=') {
        (n.trim(), v.trim().parse::<u16>().ok()?)
    } else {
        (spec.strip_prefix('+').unwrap_or(spec), 1)
    };
    let b = name.as_bytes();
    if b.len() != 4 || !b.iter().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    Some((swash::tag_from_bytes(&[b[0], b[1], b[2], b[3]]), value))
}

fn hash_chars(text: &[char]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.len().to_le_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for &c in text {
        for b in (c as u32).to_le_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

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

impl CellMetrics {
    /// The cell `k` times as high, with the text (and its lines) in the middle.
    pub fn with_line_height(self, k: f32) -> CellMetrics {
        if k == 1.0 {
            return self;
        }
        let h = (self.h * k).round().max(1.0);
        let shift = ((h - self.h) / 2.0).floor();
        let baseline = (self.baseline + shift).clamp(1.0, h);
        CellMetrics {
            h,
            baseline,
            underline_pos: (self.underline_pos + shift)
                .min(h - self.underline_thick)
                .max(0.0),
            strike_pos: (self.strike_pos + shift).clamp(0.0, h),
            ..self
        }
    }
}

/// A text size with its cell: what a terminal glyph is rasterized for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub size: f32,
    pub cell: CellMetrics,
}

/// Largest enlargement of a wide fallback glyph (see [`fallback_scale`]).
const WIDE_GROW: f32 = 1.12;
/// Share of its two cells a wide fallback glyph is enlarged to at most.
const WIDE_FILL: f32 = 0.94;
/// Smallest reduction of a fallback glyph that is too wide for its cells.
const NARROW_MIN: f32 = 0.5;

/// Size factor for a glyph of a fallback face with advance `adv` (at the text size) in `span`
/// px of cells. Fallback fonts are proportional and know nothing of the grid: a symbol wider
/// than its cell would run into the next character, so it is reduced to fit; Hangul and Han in
/// two cells of a wide-set mono font sit apart from each other, so they are enlarged a little.
fn fallback_scale(adv: f32, span: f32, cells: u32, grid: &Grid) -> f32 {
    if adv <= 0.0 || span <= 0.0 {
        return 1.0;
    }
    if adv > span {
        return (span / adv).max(NARROW_MIN);
    }
    if cells < 2 {
        return 1.0;
    }
    let tall = grid.cell.h / grid.size.max(1.0);
    (span * WIDE_FILL / adv).min(WIDE_GROW).min(tall).max(1.0)
}

/// Known macOS fallback files, tried in order before the full system database.
#[cfg(target_os = "macos")]
const FALLBACK_FILES: &[&str] = &[
    "/System/Library/Fonts/Menlo.ttc",
    "/System/Library/Fonts/AppleSDGothicNeo.ttc",
    "/System/Library/Fonts/Apple Color Emoji.ttc",
    "/System/Library/Fonts/Hiragino Sans GB.ttc",
    "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
    // Arabic, Hebrew, Devanagari and Thai with their shaping tables: Arial
    // Unicode covers the letters but not the joining and conjunct forms.
    "/System/Library/Fonts/SFArabic.ttf",
    "/System/Library/Fonts/GeezaPro.ttc",
    "/System/Library/Fonts/ArialHB.ttc",
    "/System/Library/Fonts/Kohinoor.ttc",
    // Thonburi UI, not Supplemental/Thonburi.ttc: that one is morx-only, and swash leaves its
    // Thai marks unattached (drawn with a dotted circle).
    "/System/Library/Fonts/ThonburiUI.ttc",
    "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
    "/System/Library/Fonts/Apple Symbols.ttf",
    "/System/Library/Fonts/SFNS.ttf",
];
/// Run shaping of complex scripts across cells (Arabic joining, Indic, Thai).
mod complex;
pub use complex::{Fit, ShapedCluster, script_is_rtl, shaping_script};
#[cfg(all(unix, not(target_os = "macos")))]
mod linux;
#[cfg(all(unix, not(target_os = "macos")))]
use linux::{FALLBACK_FILES, MONO_SETS, UI_FONT, UI_WIDE};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::{FALLBACK_FILES, MONO_SETS, UI_FONT, UI_WIDE};
#[cfg(not(any(unix, windows)))]
const FALLBACK_FILES: &[&str] = &[];

#[cfg(target_os = "macos")]
const UI_FONT: &[&str] = &[
    "/System/Library/Fonts/SFNS.ttf",
    "/System/Library/Fonts/Helvetica.ttc",
];
#[cfg(not(any(unix, windows)))]
const UI_FONT: &[&str] = &[];

/// The wide letters that go with [`UI_FONT`] (Korean, Chinese characters, kana): file and face for the
/// weights regular, medium and bold. Without them a Korean title is as thin as the text below it.
#[cfg(target_os = "macos")]
const UI_WIDE: &[[(&str, u32); 3]] = &[[
    ("/System/Library/Fonts/AppleSDGothicNeo.ttc", 0),
    ("/System/Library/Fonts/AppleSDGothicNeo.ttc", 2),
    ("/System/Library/Fonts/AppleSDGothicNeo.ttc", 4),
]];
#[cfg(not(any(unix, windows)))]
const UI_WIDE: &[[(&str, u32); 3]] = &[];

const DEFAULT_MONO: &[&str] = &[
    "JetBrains Mono",
    "SF Mono",
    "Menlo",
    "DejaVu Sans Mono",
    "Noto Sans Mono",
    "Liberation Mono",
    "Cascadia Mono",
    "Consolas",
    "monospace",
];

pub struct Fonts {
    pub faces: Vec<Face>,
    /// regular, bold, italic, bold italic; plus whether bold/italic must be synthesized.
    mono: [(usize, bool, bool); 4],
    /// User-configured fallback families (kept so `set_db`/`reload` re-resolve them).
    fallback_families: Vec<String>,
    /// Resolved user fallback face indices, tried in order before `fallback`.
    user_fallback: Vec<usize>,
    /// Built-in fallback faces loaded so far (`FALLBACK_FILES` order, then system DB finds).
    fallback: Vec<usize>,
    /// Next `FALLBACK_FILES` entry to load: fallback files are opened lazily, only when a
    /// glyph misses every face loaded so far (startup perf), in the same order as before.
    pending_fallback: usize,
    ui: [Option<usize>; 3],
    /// The faces of [`UI_WIDE`], opened when the first such letter is drawn.
    ui_wide: Option<[Option<usize>; 3]>,
    db: Option<Arc<fontdb::Database>>,
    /// Faces from the full system DB already tried (by path+index), to avoid reloading.
    tried: HashMap<(PathBuf, u32), Option<usize>>,
    char_face: HashMap<(char, Style), Option<(usize, u16)>>,
    ui_glyph: HashMap<(char, UiWeight), Option<(usize, u16)>>,
    ctx: ScaleContext,
    shape_ctx: ShapeContext,
    lig_cache: HashMap<(u64, Style), Vec<Ligature>>,
    /// Shaped complex-script runs (complex.rs), by run text hash, face and style.
    run_cache: HashMap<(u64, Style), Vec<ShapedCluster>>,
    /// User OpenType features (`font.features`), applied when shaping the mono face.
    features: Vec<(swash::Tag, u16)>,
    /// True when `features` holds something other than liga/calt/clig/dlig/kern: then single
    /// characters of the mono face are shaped too (stylistic sets, character variants, zero).
    single_subst: bool,
    /// `font.weight` for variable mono fonts (wght axis); None = the font's default.
    weight: Option<f32>,
    /// Setting `line_height` (see [`set_line_height`](Self::set_line_height)).
    line_height: f32,
    #[cfg(test)]
    shape_calls: usize,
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
            fallback_families: Vec::new(),
            user_fallback: Vec::new(),
            fallback: Vec::new(),
            pending_fallback: 0,
            ui: [None; 3],
            ui_wide: None,
            db,
            tried: HashMap::new(),
            char_face: HashMap::new(),
            ui_glyph: HashMap::new(),
            ctx: ScaleContext::new(),
            shape_ctx: ShapeContext::new(),
            lig_cache: HashMap::new(),
            run_cache: HashMap::new(),
            features: Vec::new(),
            single_subst: false,
            weight: None,
            line_height: 1.0,
            #[cfg(test)]
            shape_calls: 0,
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
        // Fallback files are loaded on the first glyph miss (`next_fallback`), not here.
        f.load_ui();
        f.compute_metrics();
        f
    }

    /// Load the next not-yet-opened `FALLBACK_FILES` entry into `fallback`. False when none
    /// are left. Files that fail to open are skipped, as the eager loop did.
    fn next_fallback(&mut self) -> bool {
        while let Some(p) = FALLBACK_FILES.get(self.pending_fallback) {
            self.pending_fallback += 1;
            if let Some(i) = self.load_path(Path::new(p), 0, &[]) {
                self.fallback.push(i);
                return true;
            }
        }
        false
    }

    /// Open every remaining `FALLBACK_FILES` entry (before colour lookups and the DB scan,
    /// which must see the same faces as an eager load would).
    fn load_all_fallbacks(&mut self) {
        while self.next_fallback() {}
    }

    /// The old eager startup behaviour, for before/after benchmarks.
    #[cfg(test)]
    pub(crate) fn load_all_fallbacks_for_bench(&mut self) {
        self.load_all_fallbacks();
    }

    /// Whether any colour (emoji) face is available among the built-in fallbacks.
    #[cfg(test)]
    pub(crate) fn has_color_face(&mut self) -> bool {
        self.load_all_fallbacks();
        self.faces.iter().any(|f| f.color)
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
        // Elsewhere: the first known monospace family whose regular face exists.
        #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
        for (name, files) in MONO_SETS {
            let Some(r) = self.load_path(Path::new(files[0]), 0, &[]) else {
                continue;
            };
            for (si, file) in files.iter().enumerate() {
                let got = if si == 0 {
                    Some(r)
                } else {
                    self.load_path(Path::new(file), 0, &[])
                };
                self.mono[si] = match got {
                    Some(i) => (i, false, false),
                    None => (r, si & 1 == 1, si & 2 == 2),
                };
            }
            self.family = (*name).into();
            break;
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

    /// Set user-configured fallback font families, resolved via `fontdb` and tried in order
    /// after the primary face and before the built-in fallback list and full system scan.
    /// Unknown family names are ignored and returned so the caller can warn. Clears the glyph
    /// resolve cache so subsequent lookups use the new list.
    pub fn set_fallback_families(&mut self, families: &[String]) -> Vec<String> {
        let mut unresolved = Vec::new();
        let mut resolved = Vec::new();
        let fams: Vec<String> = families.iter().map(|s| s.trim().to_string()).collect();
        if let Some(db) = self.db.clone() {
            for fam in &fams {
                if fam.is_empty() {
                    continue;
                }
                let q = fontdb::Query {
                    families: &[fontdb::Family::Name(fam.as_str())],
                    weight: fontdb::Weight::NORMAL,
                    stretch: fontdb::Stretch::Normal,
                    style: fontdb::Style::Normal,
                };
                match db.query(&q).and_then(|id| self.load_db_face(&db, id)) {
                    Some(fi) => {
                        if !resolved.contains(&fi) {
                            resolved.push(fi);
                        }
                    }
                    None => unresolved.push(fam.clone()),
                }
            }
        } else {
            for fam in &fams {
                if !fam.is_empty() {
                    unresolved.push(fam.clone());
                }
            }
        }
        self.fallback_families = fams;
        self.user_fallback = resolved;
        self.char_face.clear();
        self.ui_glyph.clear();
        unresolved
    }

    /// Change family or size. Clears caches; the caller must clear its atlas.
    pub fn reload(&mut self, family: &str, size: f32) {
        let db = self.db.clone();
        let ff = self.fallback_families.clone();
        let features = std::mem::take(&mut self.features);
        let weight = self.weight;
        let line_height = self.line_height;
        *self = Fonts::new(family, size, db);
        self.set_line_height(line_height);
        if !ff.is_empty() {
            self.set_fallback_families(&ff);
        }
        self.set_feature_tags(features);
        if weight.is_some() {
            self.set_weight(weight);
        }
    }

    fn compute_metrics(&mut self) {
        if let Some(c) = self.metrics_at(self.size) {
            self.cell = c.with_line_height(self.line_height);
        }
    }

    /// Setting `line_height`: the panes' cell height as a multiple of the font's own. The text
    /// stays in the middle of its line; monospace UI text is not affected.
    pub fn set_line_height(&mut self, k: f32) {
        self.line_height = if k.is_finite() {
            k.clamp(0.5, 3.0)
        } else {
            1.0
        };
        self.compute_metrics();
    }

    /// Cell metrics of the primary mono face at `size` physical px (whole-pixel cells). The
    /// panes use `self.cell`; monospace UI text asks for its own size.
    pub fn metrics_at(&self, size: f32) -> Option<CellMetrics> {
        let face = self.faces.get(self.mono[0].0)?;
        let font = face.font();
        let m = font.metrics(&face.coords).scale(size);
        let gm = font.glyph_metrics(&face.coords).scale(size);
        let zero = font.charmap().map('0');
        let mut w = gm.advance_width(zero);
        if w <= 0.0 {
            w = m.average_width.max(size * 0.6);
        }
        let w = w.round().max(1.0);
        let h = (m.ascent + m.descent + m.leading).round().max(1.0);
        let pad = ((h - (m.ascent + m.descent)) / 2.0).max(0.0);
        let baseline = (m.ascent + pad).round();
        let thick = (size / 14.0).round().max(1.0);
        let up = (baseline - m.underline_offset).round();
        let underline_pos = up.min(h - thick).max(baseline + 1.0);
        Some(CellMetrics {
            w,
            h,
            baseline,
            underline_pos,
            underline_thick: thick,
            strike_pos: (baseline - m.x_height / 2.0).round(),
        })
    }

    /// The panes' text size and cell.
    pub fn grid(&self) -> Grid {
        Grid {
            size: self.size,
            cell: self.cell,
        }
    }

    /// The grid of monospace UI text at `size` physical px.
    pub fn grid_at(&self, size: f32) -> Grid {
        if size == self.size && self.line_height == 1.0 {
            return self.grid();
        }
        Grid {
            size,
            cell: self.metrics_at(size).unwrap_or(self.cell),
        }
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
        // A colour emoji face before any text face: DejaVu Sans (a common Linux fallback)
        // has monochrome 😀..🙏, which would otherwise win over Noto Color Emoji.
        if default_emoji_presentation(c)
            && let Some(r) = self.color_face_styled(c, style)
        {
            self.char_face.insert((c, style), Some(r));
            return Some(r);
        }
        let (mi, _, _) = self.mono[style_index(style)];
        let mut r = None;
        let mut g = self.face_has(mi, c);
        if g != 0 && self.single_subst {
            g = self.shape_single(mi, c).unwrap_or(g);
        }
        if g != 0 {
            r = Some((mi, g));
        }
        if r.is_none() {
            for &fi in &self.user_fallback {
                let g = self.face_has(fi, c);
                if g != 0 {
                    r = Some((fi, g));
                    break;
                }
            }
        }
        if r.is_none() {
            // Loaded fallbacks first, then open the next file only on a miss. Faces found by
            // `search_db` are appended after all files, so the order matches an eager load.
            let mut k = 0;
            loop {
                while r.is_none() && k < self.fallback.len() {
                    let fi = self.fallback[k];
                    let g = self.face_has(fi, c);
                    if g != 0 {
                        r = Some((fi, g));
                    }
                    k += 1;
                }
                if r.is_some() || !self.next_fallback() {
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

    /// Resolve a face for a grapheme cluster `(base, zerowidth)`. Prefers a colour emoji face
    /// when the base or modifiers indicate emoji presentation; otherwise uses `resolve`.
    fn resolve_cluster_face(
        &mut self,
        base: char,
        zerowidth: &[char],
        style: Style,
    ) -> Option<(usize, u16)> {
        if cluster_prefers_color(base, zerowidth)
            && let Some(r) = self.color_face_styled(base, style)
        {
            return Some(r);
        }
        self.resolve(base, style)
    }

    /// A colour face that has `c`: the primary face if it is a colour font, then the
    /// fallbacks in order, then (when no colour face is loaded yet) the system DB.
    fn color_face_styled(&mut self, c: char, style: Style) -> Option<(usize, u16)> {
        self.load_all_fallbacks();
        let (mi, _, _) = self.mono[style_index(style)];
        if self.faces.get(mi).is_some_and(|f| f.color) {
            let g = self.face_has(mi, c);
            if g != 0 {
                return Some((mi, g));
            }
        }
        for &fi in self.user_fallback.iter().chain(self.fallback.iter()) {
            if self.faces.get(fi).is_some_and(|f| f.color) {
                let g = self.face_has(fi, c);
                if g != 0 {
                    return Some((fi, g));
                }
            }
        }
        if !self.faces.iter().any(|f| f.color) {
            return self.search_db_color(c);
        }
        None
    }

    /// Search the system DB for a colour emoji face containing `c`.
    fn search_db_color(&mut self, c: char) -> Option<(usize, u16)> {
        let db = self.db.clone()?;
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
            if self.faces.get(fi).is_some_and(|f| f.color) {
                let g = self.face_has(fi, c);
                if g != 0 {
                    self.fallback.push(fi);
                    return Some((fi, g));
                }
            }
        }
        None
    }

    /// Shape and rasterize a grapheme cluster (`base` + `zerowidth`) into a single `Raster`.
    /// - Single shaped glyph (ligature: ZWJ emoji, flags, keycaps, skin tones, NFC `ccmp`):
    ///   delegates directly to `raster_cell`.
    /// - Multiple shaped glyphs (base + combining marks with GPOS/offset positioning):
    ///   composites them into one raster using the shaper's advances and offsets.
    ///
    /// Returns `None` if shaping fails or no face has `base`.
    pub fn raster_cluster(
        &mut self,
        base: char,
        zerowidth: &[char],
        style: Style,
        cells: u32,
        grid: &Grid,
    ) -> Option<Raster> {
        let cells = cells.max(1);
        // Decomposed Hangul comes out of the shaper as jamo beside each other, squeezed into the
        // cell. Where one char says the same and a font has it, that one is drawn.
        let whole: String = std::iter::once(base)
            .chain(zerowidth.iter().copied())
            .collect();
        let composed = lb_term::compose::text(&whole).0;
        let mut chars = composed.chars();
        if let (false, Some(c), None) = (zerowidth.is_empty(), chars.next(), chars.next())
            && let Some((face, glyph)) = self.resolve(c, style)
        {
            return self.raster_cell(face, glyph, style, cells, grid);
        }
        let (face, _) = self.resolve_cluster_face(base, zerowidth, style)?;
        let (_, synth_b, synth_i) = self.mono[style_index(style)];
        let is_mono_face = self.mono.iter().any(|m| m.0 == face);
        let Grid { size, cell } = *grid;
        let script = cluster_script(base, zerowidth);
        let f = self.faces.get(face)?;
        let font = f.font();
        let mut text = String::with_capacity(base.len_utf8() + zerowidth.len() * 4);
        text.push(base);
        for &z in zerowidth {
            // A variation selector the face does not map shapes to .notdef and fails the whole
            // cluster. Debian's Noto Color Emoji has no U+FE0F and its keycaps are "1 U+20E3".
            if matches!(z, '\u{FE0E}' | '\u{FE0F}') && font.charmap().map(z) == 0 {
                continue;
            }
            text.push(z);
        }
        let color = f.color;
        let size_px = if color {
            (cell.h * 0.92).min(cell.w * cells as f32 * 0.92)
        } else {
            size
        };
        let mut shaper = self
            .shape_ctx
            .builder(font)
            .script(script)
            .size(size_px)
            .normalized_coords(&f.coords)
            .build();
        shaper.add_str(&text);
        let mut shaped: Vec<swash::shape::cluster::Glyph> = Vec::new();
        // Behind some ligatures of Apple's fonts (1️⃣ with its U+FE0F) swash leaves a number that no glyph
        // has. Nothing can be drawn for it, and its picture would be looked up at random offsets.
        let count = font.glyph_metrics(&[]).glyph_count();
        shaper.shape_with(|gc| {
            shaped.extend(gc.glyphs.iter().filter(|g| g.id < count));
        });
        if shaped.is_empty() || shaped.iter().any(|g| g.id == 0) {
            return None;
        }
        if shaped.len() == 1 {
            return self.raster_cell(face, shaped[0].id, style, cells, grid);
        }
        // Marks the font has no anchors for come out behind the base. Many fonts draw them to the left of
        // where they stand; those that are drawn a cell to the right, as characters of their own with a width
        // (Menlo) or without one (DejaVu Sans Mono), are put over (or under) the base below.
        let mut loose = vec![None; shaped.len()];
        for (g, (l, &z)) in shaped
            .iter_mut()
            .skip(1)
            .rev()
            .zip(loose.iter_mut().rev().zip(zerowidth.iter().rev()))
        {
            let class = z.combining_class();
            if class != 0 && g.x == 0.0 {
                *l = Some(class);
                g.advance = 0.0;
            }
        }
        let f = self.faces.get(face)?;
        let font = f.font();
        let span = cell.w * cells as f32;
        let adv: f32 = shaped.iter().map(|g| g.advance).sum();
        let fit = if color || is_mono_face {
            1.0
        } else {
            fallback_scale(adv, span, cells, grid)
        };
        let mut scaler = self
            .ctx
            .builder(font)
            .size(size_px * fit)
            .hint(false)
            .normalized_coords(&f.coords)
            .build();
        let bold = style.bold && (synth_b || !is_mono_face);
        let italic = style.italic && (synth_i || !is_mono_face);
        let mut pen_x = 0.0f32;
        let mut pieces: Vec<ShapedGlyphPiece> = Vec::with_capacity(shaped.len());
        for (g, loose) in shaped.iter().zip(loose) {
            let gx = pen_x + g.x * fit;
            let gy = g.y * fit;
            pen_x += g.advance * fit;
            let ix = gx.round() as i32;
            let iy = gy.round() as i32;
            let mut render = Render::new(&[
                Source::ColorBitmap(StrikeWith::BestFit),
                Source::ColorOutline(0),
                Source::Outline,
            ]);
            render.format(Format::Alpha);
            if bold && !color {
                render.embolden((size / 24.0).max(0.5));
            }
            if italic && !color {
                render.transform(Some(Transform::skew(
                    swash::zeno::Angle::from_degrees(12.0),
                    swash::zeno::Angle::ZERO,
                )));
            }
            render.offset(Vector::new(gx - ix as f32, gy - iy as f32));
            let Some(img) = render.render(&mut scaler, g.id) else {
                continue;
            };
            let p = img.placement;
            if p.width == 0 || p.height == 0 {
                continue;
            }
            let (is_color, data) = match img.content {
                Content::Mask => (false, img.data),
                Content::SubpixelMask => (false, collapse_subpixel(img.data)),
                Content::Color => {
                    let mut d = img.data;
                    premultiply_rgba(&mut d);
                    (true, d)
                }
            };
            let mut piece = ShapedGlyphPiece {
                left: ix + p.left,
                top: iy + p.top,
                w: p.width,
                h: p.height,
                color: is_color,
                data,
            };
            if let Some(class) = loose
                && 2 * p.left + p.width as i32 > 0
            {
                attach(&mut piece, &pieces, class);
            }
            pieces.push(piece);
        }
        let mut r = composite_pieces(&pieces)?;
        if r.color {
            let target_h = (cell.h * 0.92).min(cell.w * cells as f32 * 0.92);
            if r.h as f32 > target_h * 1.05 && r.h > 0 {
                r = scale_rgba(&r, target_h / r.h as f32);
            }
            r.left = ((span - r.w as f32) / 2.0).round() as i32;
            r.top = (cell.baseline - (cell.h - r.h as f32) / 2.0).round() as i32;
        } else if (cells >= 2 || !is_mono_face) && pen_x > 0.0 {
            r.left += ((span - pen_x) / 2.0).round() as i32;
        }
        Some(r)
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

    /// Apply `settings.font_features` (list of strings) and `settings.font_weight` (number).
    /// Invalid feature entries are reported on stderr and skipped.
    pub fn apply_settings(&mut self, settings: &serde_json::Value) {
        let k = line_height_of(settings);
        if k != self.line_height {
            self.set_line_height(k);
        }
        let feats: Vec<String> = settings
            .get("font_features")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let bad = self.set_features(&feats);
        if !bad.is_empty() {
            lb_common::errln!("ladybird: font.features: ignored {}", bad.join(", "));
        }
        let w = settings
            .get("font_weight")
            .and_then(|v| v.as_f64())
            .map(|w| w as f32);
        if w != self.weight {
            if w.is_none() {
                // Back to the default instances: reload the family.
                let (fam, size) = (self.family.clone(), self.size);
                self.weight = None;
                self.reload(&fam, size);
            } else {
                self.set_weight(w);
            }
        }
    }

    /// Set the OpenType features from `font.features` entries: `"calt"`, `"+ss01"` (on),
    /// `"-liga"` (off), `"cv05=2"` (a value). Returns the entries that are not valid. The caller
    /// clears its glyph atlas.
    pub fn set_features(&mut self, specs: &[String]) -> Vec<String> {
        let mut bad = Vec::new();
        let mut tags = Vec::new();
        for spec in specs {
            match parse_feature(spec) {
                Some(f) => tags.push(f),
                None => bad.push(spec.clone()),
            }
        }
        self.set_feature_tags(tags);
        bad
    }

    fn set_feature_tags(&mut self, tags: Vec<(swash::Tag, u16)>) {
        const RUN_ONLY: [&[u8; 4]; 5] = [b"liga", b"calt", b"clig", b"dlig", b"kern"];
        self.single_subst = tags
            .iter()
            .any(|(t, _)| !RUN_ONLY.iter().any(|r| swash::tag_from_bytes(r) == *t));
        self.features = tags;
        self.char_face.clear();
        self.lig_cache.clear();
        self.run_cache.clear();
    }

    /// Whether the configured features turn on run shaping (`calt`, `liga`, `dlig`, `clig`):
    /// the GUI then shapes runs even when `font.ligatures` is off.
    pub fn features_shape_runs(&self) -> bool {
        self.features.iter().any(|(t, v)| {
            *v != 0
                && [b"liga", b"calt", b"clig", b"dlig"]
                    .iter()
                    .any(|r| swash::tag_from_bytes(r) == *t)
        })
    }

    /// Set `font.weight` (100..=1000) for variable mono fonts with a `wght` axis: regular and
    /// italic use it, bold uses `weight + 300` (at least 700). Static fonts are unchanged.
    /// The caller clears its glyph atlas.
    pub fn set_weight(&mut self, weight: Option<f32>) {
        self.weight = weight.map(|w| w.clamp(100.0, 1000.0));
        let Some(w) = self.weight else {
            return;
        };
        let bold_w = (w + 300.0).clamp(700.0, 1000.0);
        let mut made: HashMap<(usize, u32), Option<usize>> = HashMap::new();
        for si in 0..4 {
            let (fi, synth_b, synth_i) = self.mono[si];
            let bold = si & 1 == 1;
            let want = if bold && (synth_b || self.face_weight(fi).is_some_and(|v| v >= 600.0)) {
                bold_w
            } else {
                w
            };
            let key = (fi, want as u32);
            let ix = *made.entry(key).or_insert_with(|| self.with_wght(fi, want));
            if let Some(ix) = ix {
                // A variable face drawn at the bold weight needs no synthetic emboldening.
                self.mono[si] = (ix, synth_b && want < 600.0, synth_i);
            }
        }
        self.char_face.clear();
        self.lig_cache.clear();
        self.run_cache.clear();
        self.compute_metrics();
    }

    /// The wght coordinate a face was loaded with (None = default instance or static).
    fn face_weight(&self, fi: usize) -> Option<f32> {
        let wght = swash::tag_from_bytes(b"wght");
        self.faces
            .get(fi)?
            .vars
            .iter()
            .find(|(t, _)| *t == wght)
            .map(|v| v.1)
    }

    /// A copy of face `fi` at weight `w`, if it has a wght axis.
    fn with_wght(&mut self, fi: usize, w: f32) -> Option<usize> {
        let wght = swash::tag_from_bytes(b"wght");
        let f = self.faces.get(fi)?;
        let font = f.font();
        let axis = font.variations().find(|v| v.tag() == wght)?;
        let w = w.clamp(axis.min_value(), axis.max_value());
        let mut vars: Vec<(swash::Tag, f32)> =
            f.vars.iter().copied().filter(|(t, _)| *t != wght).collect();
        vars.push((wght, w));
        let coords: Vec<i16> = font
            .variations()
            .normalized_coords(vars.iter().copied())
            .collect();
        let face = Face {
            data: f.data.clone(),
            offset: f.offset,
            key: CacheKey::new(),
            coords,
            vars,
            color: f.color,
        };
        self.faces.push(face);
        Some(self.faces.len() - 1)
    }

    /// The glyph the user's features pick for `c` on its own (stylistic sets, character
    /// variants); None when shaping gives anything but one glyph.
    fn shape_single(&mut self, fi: usize, c: char) -> Option<u16> {
        let f = self.faces.get(fi)?;
        let font = f.font();
        let charmap = font.charmap();
        let mut shaper = self
            .shape_ctx
            .builder(font)
            .script(Script::Latin)
            .size(self.size)
            .normalized_coords(&f.coords)
            .features(self.features.iter().copied())
            .build();
        let mut cluster = CharCluster::new();
        let mut parser = Parser::new(
            Script::Latin,
            std::iter::once(Token {
                ch: c,
                offset: 0,
                len: 1,
                info: c.properties().into(),
                data: 0,
            }),
        );
        while parser.next(&mut cluster) {
            cluster.map(|ch| charmap.map(ch));
            shaper.add_cluster(&cluster);
        }
        let mut out = None;
        let mut n = 0;
        shaper.shape_with(|gc| {
            n += gc.glyphs.len();
            out = gc.glyphs.first().map(|g| g.id);
        });
        if n == 1 {
            out.filter(|&g| g != 0)
        } else {
            None
        }
    }

    /// Shape `text` with the primary face (`liga` and `calt` enabled) and return only clusters
    /// where a single glyph covers 2 or more consecutive characters (e.g. `->`, `=>`, `!=`, `===`
    /// in ligature fonts such as JetBrains Mono or Fira Code). Results are cached by
    /// `(text hash, style)` in a bounded cache (`LIG_CACHE_MAX`, cleared when full) so
    /// steady-state frames perform no shaping.
    ///
    /// How `PaneView::build_row` (in `crates/lb-gui/src/term/mod.rs`) should call this:
    /// - Only when the `font_ligatures` setting is `true`.
    /// - Only for maximal contiguous runs of plain-text cells (not spacer, not wide, not hidden,
    ///   not `has_extra`, not `' '`/`'\0'`, and not box-drawing chars) that share the same
    ///   `Style` (and foreground color `fgf`).
    /// - Split runs around the cursor cell when the cursor is on the current row, so shaping
    ///   never spans across the cursor cell.
    /// - For each run starting at `run_start` with chars `run_chars: &[char]`, call:
    ///   `let ligs = glyphs.fonts.ligature_runs(&run_chars, style);`
    /// - Walk `col_off` from `0..run_chars.len()`: if a `Ligature` starts at `col_off`, draw it
    ///   with `glyphs.ligature(lig.face, lig.glyph, style, lig.cells as u32)` at
    ///   `x0 + (run_start + lig.start) as f32 * cell.w` and `y + cell.baseline`, then skip the
    ///   per-cell glyph draws for the `lig.cells` covered cells (still emit underlines,
    ///   strikethroughs, and hover underlines per cell as before).
    pub fn ligature_runs(&mut self, text: &[char], style: Style) -> Vec<Ligature> {
        if text.len() < 2 {
            return Vec::new();
        }
        self.feature_runs(text, style)
    }

    /// Shaping behind `ligature_runs`: liga/calt on unless `font.features` turns them off, plus
    /// one-cell contextual alternates (calt-style ligature fonts) wherever the shaped glyph
    /// differs from the one the cell would draw on its own.
    fn feature_runs(&mut self, text: &[char], style: Style) -> Vec<Ligature> {
        let key = (hash_chars(text), style);
        if let Some(cached) = self.lig_cache.get(&key) {
            return cached.clone();
        }
        let (face_idx, _, _) = self.mono[style_index(style)];
        let Some(f) = self.faces.get(face_idx) else {
            return Vec::new();
        };
        #[cfg(test)]
        {
            self.shape_calls += 1;
        }
        let mut feats: Vec<(swash::Tag, u16)> = vec![
            (swash::tag_from_bytes(b"liga"), 1),
            (swash::tag_from_bytes(b"calt"), 1),
        ];
        for &(t, v) in &self.features {
            feats.retain(|(x, _)| *x != t);
            feats.push((t, v));
        }
        let font = f.font();
        let charmap = font.charmap();
        let mut shaper = self
            .shape_ctx
            .builder(font)
            .script(Script::Latin)
            .size(self.size)
            .normalized_coords(&f.coords)
            .features(feats.iter().copied())
            .build();
        let mut cluster = CharCluster::new();
        let mut parser = Parser::new(
            Script::Latin,
            text.iter().enumerate().map(|(i, &ch)| Token {
                ch,
                offset: i as u32,
                len: 1,
                info: ch.properties().into(),
                data: 0,
            }),
        );
        while parser.next(&mut cluster) {
            cluster.map(|ch| charmap.map(ch));
            shaper.add_cluster(&cluster);
        }
        // (start, cells, glyph, is_ligature)
        let mut shaped: Vec<(usize, usize, u16, bool)> = Vec::new();
        shaper.shape_with(|gc| {
            let start = gc.source.start as usize;
            let cells = (gc.source.end as usize).saturating_sub(start);
            if gc.glyphs.len() == 1 && gc.glyphs[0].id != 0 {
                shaped.push((
                    start,
                    cells,
                    gc.glyphs[0].id,
                    gc.is_ligature() && cells >= 2,
                ));
            }
        });
        let mut out = Vec::new();
        for (start, cells, glyph, lig) in shaped {
            if lig {
                out.push(Ligature {
                    start,
                    cells,
                    glyph,
                    face: face_idx,
                });
            } else if cells == 1
                && let Some(&ch) = text.get(start)
                && self.resolve(ch, style) != Some((face_idx, glyph))
                && self.face_has(face_idx, ch) != 0
            {
                out.push(Ligature {
                    start,
                    cells: 1,
                    glyph,
                    face: face_idx,
                });
            }
        }
        if self.lig_cache.len() >= LIG_CACHE_MAX {
            self.lig_cache.clear();
        }
        self.lig_cache.insert(key, out.clone());
        out
    }

    /// Rasterize a ligature glyph spanning `cells` cells with the same metrics and baseline as
    /// `raster_cell`, padded horizontally to `cells * cell.w` (preserving any overhang pixels).
    pub fn raster_ligature(
        &mut self,
        face: usize,
        glyph: u16,
        style: Style,
        cells: u32,
        grid: &Grid,
    ) -> Option<Raster> {
        if cells == 0 || glyph == 0 {
            return None;
        }
        // An empty glyph (a calt-style ligature's spacer) still replaces its cell's glyph:
        // a 1x1 transparent raster.
        let blank = Raster {
            left: 0,
            top: 0,
            w: 1,
            h: 1,
            color: false,
            data: vec![0],
        };
        self.faces.get(face)?;
        let mut r = self
            .raster_cell(face, glyph, style, cells, grid)
            .filter(|r| r.w > 0 && r.h > 0)
            .unwrap_or(blank);
        let target_w = (grid.cell.w * cells as f32).round().max(1.0) as u32;
        let min_x = r.left.min(0);
        let max_x = (r.left + r.w as i32).max(target_w as i32);
        let out_w = (max_x - min_x) as u32;
        if out_w != r.w || min_x != r.left {
            let bpp = if r.color { 4 } else { 1 };
            let mut out = vec![0u8; out_w as usize * r.h as usize * bpp];
            let x_off = (r.left - min_x) as usize * bpp;
            let row_bytes = r.w as usize * bpp;
            let stride = out_w as usize * bpp;
            for y in 0..r.h as usize {
                let src = y * row_bytes;
                let dst = y * stride + x_off;
                out[dst..dst + row_bytes].copy_from_slice(&r.data[src..src + row_bytes]);
            }
            r.left = min_x;
            r.w = out_w;
            r.data = out;
        }
        Some(r)
    }

    /// Rasterize a terminal glyph. `cells` = 1 or 2 (wide). Offsets are relative to the cell's
    /// top-left (left) and baseline (top, positive up). Glyphs of fallback faces are fitted to
    /// their cells ([`fallback_scale`]) and centred in them.
    pub fn raster_cell(
        &mut self,
        face: usize,
        glyph: u16,
        style: Style,
        cells: u32,
        grid: &Grid,
    ) -> Option<Raster> {
        let (_, synth_b, synth_i) = self.mono[style_index(style)];
        let is_mono_face = self.mono.iter().any(|m| m.0 == face);
        let Grid { size, cell } = *grid;
        let f = self.faces.get(face)?;
        let font = f.font();
        let color = f.color;
        let span = cell.w * cells as f32;
        let mut size_px = size;
        if color {
            // Fit emoji into the cell height (and width of `cells`).
            size_px = (cell.h * 0.92).min(span * 0.92);
        } else if !is_mono_face {
            let adv = font
                .glyph_metrics(&f.coords)
                .scale(size)
                .advance_width(glyph);
            size_px = size * fallback_scale(adv, span, cells, grid);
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
        // Centre wide (CJK), multi-cell and fallback glyphs in their cell span.
        let centre = if (cells >= 2 || !is_mono_face) && adv > 0.0 {
            ((span - adv) / 2.0).round() as i32
        } else {
            0
        };
        match img.content {
            Content::Mask => r.left += centre,
            Content::SubpixelMask => {
                // Collapse RGBA subpixel to alpha.
                r.data = collapse_subpixel(r.data);
                r.left += centre;
            }
            Content::Color => {
                r.color = true;
                // swash gives straight alpha; premultiply. Scale bitmaps that came out at a strike size.
                premultiply_rgba(&mut r.data);
                let target_h = (cell.h * 0.92).min(span * 0.92);
                if r.h as f32 > target_h * 1.05 && r.h > 0 {
                    r = scale_rgba(&r, target_h / r.h as f32);
                }
                // Centre in the cell(s), vertically within the line.
                r.left = ((span - r.w as f32) / 2.0).round() as i32;
                r.top = (cell.baseline - (cell.h - r.h as f32) / 2.0).round() as i32;
            }
        }
        Some(r)
    }

    /// One cluster of monospace text (see `render::mono`) for `grid`: box and block characters
    /// drawn procedurally, sequences shaped, everything else as the panes draw it.
    pub fn raster_mono(
        &mut self,
        cluster: &str,
        cells: u32,
        bold: bool,
        grid: &Grid,
    ) -> Option<Raster> {
        let mut it = cluster.chars();
        let base = it.next()?;
        if base.is_whitespace() || base.is_control() {
            return None;
        }
        let style = Style {
            bold,
            italic: false,
        };
        let rest: Vec<char> = it.collect();
        if !rest.is_empty()
            && let Some(r) = self.raster_cluster(base, &rest, style, cells, grid)
        {
            return Some(r);
        }
        if super::boxdraw::handles(base) {
            let (w, h) = ((grid.cell.w as u32) * cells.max(1), grid.cell.h as u32);
            let line = grid.cell.underline_thick as u32;
            let data = super::boxdraw::rasterize(base, w, h, line)?;
            return Some(Raster {
                left: 0,
                top: grid.cell.baseline as i32,
                w,
                h,
                color: false,
                data,
            });
        }
        let (face, g) = self.resolve(base, style)?;
        self.raster_cell(face, g, style, cells, grid)
    }

    /// The face for wide letters in UI text of the weight `wi`.
    fn ui_wide(&mut self, wi: usize) -> Option<usize> {
        if self.ui_wide.is_none() {
            let mut found = [None; 3];
            for set in UI_WIDE {
                let mut last = None;
                for (i, (file, face)) in set.iter().enumerate() {
                    // Without that weight, the one before it.
                    last = self.load_path(Path::new(file), *face, &[]).or(last);
                    found[i] = last;
                }
                if last.is_some() {
                    break;
                }
            }
            self.ui_wide = Some(found);
        }
        self.ui_wide.and_then(|f| f[wi])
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
        // Not the terminal's font, which may be a monospace one with Korean letters of its own.
        let wide = unicode_width::UnicodeWidthChar::width(c) == Some(2);
        if r.is_none()
            && wide
            && !default_emoji_presentation(c)
            && let Some(fi) = self.ui_wide(wi)
        {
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
            data = collapse_subpixel(data);
        }
        if color {
            premultiply_rgba(&mut data);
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

/// The `line_height` setting. Servers before 0.7 (they have no `undo_close_s`) send 1.2, a
/// default that nothing applied back then: text must not grow until such a server is restarted.
fn line_height_of(settings: &serde_json::Value) -> f32 {
    let k = settings.get("line_height").and_then(|v| v.as_f64());
    let old_default = k == Some(1.2) && settings.get("undo_close_s").is_none();
    k.filter(|_| !old_default).unwrap_or(1.0) as f32
}

#[cfg(test)]
mod line_height_tests {
    use super::line_height_of;
    use serde_json::json;

    #[test]
    fn the_unused_default_of_older_servers_is_ignored() {
        assert_eq!(line_height_of(&json!({ "line_height": 1.2 })), 1.0);
        let new = json!({ "line_height": 1.2, "undo_close_s": 8 });
        assert_eq!(line_height_of(&new), 1.2);
        assert_eq!(line_height_of(&json!({ "line_height": 1.4 })), 1.4);
        assert_eq!(line_height_of(&json!({})), 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGULAR: Style = Style {
        bold: false,
        italic: false,
    };

    fn has_family(db: &fontdb::Database, fam: &str) -> bool {
        db.query(&fontdb::Query {
            families: &[fontdb::Family::Name(fam)],
            weight: fontdb::Weight::NORMAL,
            stretch: fontdb::Stretch::Normal,
            style: fontdb::Style::Normal,
        })
        .is_some()
    }

    fn face_family(fonts: &Fonts, fi: usize) -> Option<String> {
        fonts.faces.get(fi).and_then(|f| {
            f.font()
                .localized_strings()
                .find_by_id(swash::StringId::Family, None)
                .map(|s| s.to_string())
        })
    }

    /// A Korean title is heavier than the text below it, like a Latin one, whatever the terminal's font has.
    #[test]
    fn korean_in_the_window_has_the_three_weights() {
        let mut fonts = Fonts::new("Menlo", 14.0, None);
        let weights = [UiWeight::Regular, UiWeight::Medium, UiWeight::Bold];
        if fonts.ui_wide(0).is_none() || fonts.ui_wide(1) == fonts.ui_wide(0) {
            eprintln!("skipping korean_in_the_window_has_the_three_weights: no such font here");
            return;
        }
        for c in ['가', '설', '日'] {
            let ink = weights.map(|w| {
                let (face, g) = fonts.ui_glyph(c, w).expect("a face has it");
                let r = fonts.raster_ui(face, g, 48.0, 0.0).expect("it is drawn");
                r.data.iter().map(|a| u32::from(*a)).sum::<u32>()
            });
            assert!(ink[0] < ink[1], "{c}: medium {ink:?}");
            assert!(ink[1] <= ink[2], "{c}: bold {ink:?}");
        }
        // Whatever else the window writes comes from its own font, if that has it.
        let own = fonts.ui[1].expect("a font for the window");
        for c in ['A', '⌘'] {
            if fonts.face_has(own, c) != 0 {
                let from = fonts.ui_glyph(c, UiWeight::Medium).map(|r| r.0);
                assert_eq!(from, Some(own), "{c}");
            }
        }
        let emoji = fonts.ui_glyph('😀', UiWeight::Medium).map(|r| r.0);
        assert!(emoji.is_none() || emoji.is_some_and(|fi| fonts.faces[fi].color));
    }

    #[test]
    fn fallback_order_and_cache_clear() {
        let db = system_db();
        if !has_family(&db, "Menlo") || !has_family(&db, "Apple SD Gothic Neo") {
            eprintln!(
                "skipping fallback_order_and_cache_clear: Menlo or Apple SD Gothic Neo missing"
            );
            return;
        }
        let alt = if has_family(&db, "Hiragino Sans GB") {
            "Hiragino Sans GB"
        } else {
            eprintln!("skipping fallback_order_and_cache_clear: Hiragino Sans GB missing");
            return;
        };

        let mut fonts = Fonts::new("Menlo", 14.0, Some(db));
        let (primary_a, _) = fonts.resolve('A', REGULAR).expect("Menlo should have 'A'");
        assert_eq!(primary_a, fonts.mono[0].0);

        // First: alt before Apple SD Gothic Neo.
        let unresolved =
            fonts.set_fallback_families(&[alt.to_string(), "Apple SD Gothic Neo".to_string()]);
        assert!(
            unresolved.is_empty(),
            "unexpected unresolved: {unresolved:?}"
        );
        let (f_first, _) = fonts.resolve('日', REGULAR).expect("'日' should resolve");
        assert_eq!(face_family(&fonts, f_first).as_deref(), Some(alt));

        // Flip order: resolve cache must clear so '日' now resolves to Apple SD Gothic Neo.
        let unresolved =
            fonts.set_fallback_families(&["Apple SD Gothic Neo".to_string(), alt.to_string()]);
        assert!(
            unresolved.is_empty(),
            "unexpected unresolved: {unresolved:?}"
        );
        let (f_second, _) = fonts.resolve('日', REGULAR).expect("'日' should resolve");
        assert_ne!(f_first, f_second);
        assert_eq!(
            face_family(&fonts, f_second).as_deref(),
            Some("Apple SD Gothic Neo")
        );

        // Primary face still wins for chars it contains.
        let (after_a, _) = fonts
            .resolve('A', REGULAR)
            .expect("Menlo should still have 'A'");
        assert_eq!(after_a, fonts.mono[0].0);
    }

    #[test]
    fn fallback_reports_unresolved_names() {
        let db = system_db();
        let has_menlo = has_family(&db, "Menlo");
        let mut fonts = Fonts::new("Menlo", 14.0, Some(db));
        let unresolved = fonts.set_fallback_families(&[
            "NoSuchLadybirdFontXYZ".to_string(),
            "Menlo".to_string(),
            "AnotherMissingFontABC".to_string(),
        ]);
        if has_menlo {
            assert_eq!(
                unresolved,
                vec![
                    "NoSuchLadybirdFontXYZ".to_string(),
                    "AnotherMissingFontABC".to_string(),
                ]
            );
            assert_eq!(fonts.user_fallback.len(), 1);
        } else {
            assert_eq!(unresolved.len(), 3);
        }
    }

    #[test]
    fn fallback_preserved_across_reload() {
        let db = system_db();
        if !has_family(&db, "Menlo") || !has_family(&db, "Apple SD Gothic Neo") {
            eprintln!("skipping fallback_preserved_across_reload: required fonts missing");
            return;
        }
        let mut fonts = Fonts::new("Menlo", 14.0, Some(db));
        let unresolved = fonts.set_fallback_families(&["Apple SD Gothic Neo".to_string()]);
        assert!(unresolved.is_empty());
        fonts.reload("Menlo", 16.0);
        let (fi, _) = fonts
            .resolve('한', REGULAR)
            .expect("'한' should resolve after reload");
        assert_eq!(
            face_family(&fonts, fi).as_deref(),
            Some("Apple SD Gothic Neo")
        );
    }

    #[test]
    fn ligature_runs_empty_for_menlo() {
        let db = system_db();
        if !has_family(&db, "Menlo") {
            eprintln!("skipping ligature_runs_empty_for_menlo: Menlo missing");
            return;
        }
        let mut fonts = Fonts::new("Menlo", 14.0, Some(db));
        let sample: Vec<char> = "a -> b != c === d => e".chars().collect();
        let ligs = fonts.ligature_runs(&sample, REGULAR);
        assert!(ligs.is_empty(), "Menlo should have no ligatures: {ligs:?}");
    }

    #[test]
    fn ligature_runs_for_installed_ligature_font() {
        let db = system_db();
        let candidates = [
            "JetBrains Mono",
            "Fira Code",
            "Cascadia Code",
            "Iosevka",
            "Monaspace Neon",
            "Victor Mono",
        ];
        let Some(fam) = candidates.into_iter().find(|f| has_family(&db, f)) else {
            eprintln!(
                "SKIP ligature_runs_for_installed_ligature_font: none of {candidates:?} is \
                 installed, so ligatures are only checked for the no-ligature case (Menlo)"
            );
            return;
        };
        let mut fonts = Fonts::new(fam, 14.0, Some(db));
        let sample: Vec<char> = "a -> b != c".chars().collect();
        let ligs = fonts.ligature_runs(&sample, REGULAR);
        assert!(
            !ligs.is_empty(),
            "expected ligatures from {fam} for \"a -> b != c\""
        );
        // Either one glyph over both chars (liga) or per-char contextual alternates (calt:
        // Fira Code, JetBrains Mono): every substitution sits on `->` (2..4) or `!=` (7..9).
        for lig in &ligs {
            assert!(
                (2..4).contains(&lig.start) || (7..9).contains(&lig.start),
                "unexpected ligature: {lig:?}"
            );
            assert!(lig.start + lig.cells <= 4 || (7..=9).contains(&(lig.start + lig.cells)));
            assert_ne!(lig.glyph, 0);
            assert_eq!(lig.face, fonts.mono[0].0);
        }
        // End to end into the atlas: every substitution rasterizes (spacers as blanks).
        let mut cache = crate::render::GlyphCache::new(fonts, 512, 2048, 256, 512);
        for lig in &ligs {
            assert!(
                cache
                    .ligature(lig.face, lig.glyph, REGULAR, lig.cells as u32)
                    .is_some(),
                "{lig:?}"
            );
        }
        // `font.features = {"-calt", "-liga"}` turns them off.
        let mut fonts = std::mem::replace(&mut cache.fonts, Fonts::new("Menlo", 14.0, None));
        assert!(
            fonts
                .set_features(&["-calt".into(), "-liga".into()])
                .is_empty()
        );
        assert!(fonts.ligature_runs(&sample, REGULAR).is_empty());
    }

    /// `Fonts` whose mono faces are all the font file `path`; None when it is not there.
    fn with_mono(path: &Path) -> Option<Fonts> {
        let mut f = Fonts::new("Menlo", 14.0, None);
        let fi = f.load_path(path, 0, &[])?;
        f.mono = [(fi, false, false); 4];
        f.char_face.clear();
        Some(f)
    }

    /// (start, text covered) of each substitution in `text`.
    fn subs(f: &mut Fonts, text: &str) -> Vec<(usize, String)> {
        let v: Vec<char> = text.chars().collect();
        f.ligature_runs(&v, REGULAR)
            .iter()
            .map(|l| (l.start, v[l.start..l.start + l.cells].iter().collect()))
            .collect()
    }

    /// No programming font with ligatures ships with macOS, so the shaping path runs on the
    /// real ligatures of a system font (`liga`: ffi, fi), and on a contextual alternate
    /// (`calt`: the raised colon between digits).
    #[test]
    fn ligatures_of_system_fonts() {
        let dir = Path::new("/System/Library/Fonts");
        let Some(mut f) = with_mono(&dir.join("Supplemental/Trattatello.ttf")) else {
            eprintln!("SKIP ligatures_of_system_fonts: Trattatello.ttf not found");
            return;
        };
        assert_eq!(
            subs(&mut f, "office fi"),
            [(1, "ffi".into()), (7, "fi".into())]
        );
        // One glyph replaces three cells and is padded to all of them.
        let lig = f.ligature_runs(&['f', 'f', 'i'], REGULAR)[0];
        let grid = f.grid();
        let r = f
            .raster_ligature(lig.face, lig.glyph, REGULAR, 3, &grid)
            .unwrap();
        assert!(r.w as f32 >= (grid.cell.w * 3.0).floor(), "{}", r.w);
        assert!(r.data.iter().any(|&v| v > 128));
        // Runs of one character, and the feature turned off: nothing.
        assert!(f.ligature_runs(&['f'], REGULAR).is_empty());
        assert!(f.set_features(&["-liga".into()]).is_empty());
        assert!(subs(&mut f, "office fi").is_empty());

        if let Some(mut f) = with_mono(&dir.join("SFNS.ttf")) {
            assert_eq!(subs(&mut f, "at 3:15"), [(4, ":".into())]);
            assert!(subs(&mut f, "at a:b").is_empty(), "only between digits");
        }
    }

    /// Arrow ligatures as programming fonts have them (`->`, `=>`, `<->`), from the Inter font
    /// in the sources of a crate some Rust project on this machine may have fetched.
    #[test]
    fn arrow_ligatures_of_inter() {
        let src = std::env::var_os("HOME")
            .map(|h| Path::new(&h).join(".cargo/registry/src"))
            .and_then(|d| std::fs::read_dir(d).ok());
        let font = src
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|r| std::fs::read_dir(r.path()).ok())
            .flatten()
            .flatten()
            .filter(|c| c.file_name().to_string_lossy().starts_with("cosmic-text-"))
            .map(|c| c.path().join("fonts/InterVariable.ttf"))
            .find(|p| p.is_file());
        let Some(mut f) = font.as_deref().and_then(with_mono) else {
            eprintln!("SKIP arrow_ligatures_of_inter: no Inter font file on this machine");
            return;
        };
        assert_eq!(
            subs(&mut f, "a -> b => c <-> d"),
            [(2, "->".into()), (7, "=>".into()), (12, "<->".into())]
        );
        assert!(f.set_features(&["-calt".into()]).is_empty());
        assert!(subs(&mut f, "a -> b => c <-> d").is_empty());
    }

    /// A mark the font cannot attach (Menlo and DejaVu Sans Mono have no anchor for a second one) goes over
    /// its base, not into the next cell. The fonts of a Linux desktop are where bidi_tests looks for them.
    #[test]
    fn unattached_marks_stay_on_their_base() {
        marks_stay_on_their_base(Fonts::new("Menlo", 28.0, None));
        let linux = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.scratch/bidi/dejavu/DejaVuSansMono.ttf");
        if let Some(f) = with_mono(&linux) {
            marks_stay_on_their_base(f);
        }
    }

    fn marks_stay_on_their_base(mut f: Fonts) {
        let grid = f.grid();
        let plain = f.raster_cluster('a', &['\u{323}'], REGULAR, 1, &grid);
        let both = f.raster_cluster('\u{1EA1}', &['\u{308}'], REGULAR, 1, &grid);
        let (Some(plain), Some(both)) = (plain, both) else {
            eprintln!("SKIP unattached_marks_stay_on_their_base: no face shapes it");
            return;
        };
        assert!(
            both.left >= -2 && both.left + both.w as i32 <= grid.cell.w as i32 + 2,
            "ink from {} to {} in a {} px cell",
            both.left,
            both.left + both.w as i32,
            grid.cell.w
        );
        assert!(both.top > plain.top, "the dieresis is above the letter");
    }

    #[test]
    fn feature_specs_parse() {
        let t = |s: &[u8; 4]| swash::tag_from_bytes(s);
        assert_eq!(parse_feature("calt"), Some((t(b"calt"), 1)));
        assert_eq!(parse_feature("+ss01"), Some((t(b"ss01"), 1)));
        assert_eq!(parse_feature("-liga"), Some((t(b"liga"), 0)));
        assert_eq!(parse_feature(" cv05 = 2 "), Some((t(b"cv05"), 2)));
        assert_eq!(parse_feature("toolong"), None);
        assert_eq!(parse_feature("ss0"), None);
        assert_eq!(parse_feature("cv05=x"), None);
        let mut f = Fonts::new("Menlo", 14.0, None);
        let bad = f.set_features(&["calt".into(), "nope!".into(), "zero".into()]);
        assert_eq!(bad, vec!["nope!".to_string()]);
        assert!(f.single_subst, "zero is a per-character feature");
        assert!(f.features_shape_runs());
        f.set_features(&["-calt".into()]);
        assert!(!f.features_shape_runs() && !f.single_subst);
    }

    /// Stylistic features that change single characters (ssXX, cvXX, zero, ...) reach the
    /// per-cell path: tried against every such feature of the installed SF Mono / Menlo faces.
    #[test]
    fn single_char_features_change_cell_glyphs() {
        let mut f = Fonts::new("Menlo", 14.0, None);
        let cands = [
            "/System/Library/Fonts/SFNSMono.ttf",
            "/System/Library/Fonts/Menlo.ttc",
        ];
        let Some(fi) = cands.iter().find_map(|p| f.load_path(Path::new(p), 0, &[])) else {
            eprintln!("SKIP single_char_features_change_cell_glyphs: no SF Mono or Menlo file");
            return;
        };
        f.mono = [(fi, false, false); 4];
        f.char_face.clear();
        let mut tags: Vec<String> = Vec::new();
        for feat in f.faces[fi].font().features() {
            let tag = feat.tag().to_be_bytes();
            let name = String::from_utf8_lossy(&tag).to_string();
            if (name.starts_with("ss") || name.starts_with("cv") || name == "zero")
                && !tags.contains(&name)
            {
                tags.push(name);
            }
        }
        if tags.is_empty() {
            eprintln!("SKIP single_char_features_change_cell_glyphs: no ss/cv/zero features");
            return;
        }
        let ascii: Vec<char> = ('!'..='~').collect();
        let plain: Vec<_> = ascii.iter().map(|&c| f.resolve(c, REGULAR)).collect();
        let mut changed = Vec::new();
        for tag in &tags {
            f.set_features(std::slice::from_ref(tag));
            let n = ascii
                .iter()
                .zip(&plain)
                .filter(|(c, p)| f.resolve(**c, REGULAR) != **p)
                .count();
            if n > 0 {
                changed.push((tag.clone(), n));
            }
        }
        eprintln!("features {tags:?}; changed glyphs: {changed:?}");
        assert!(
            !changed.is_empty(),
            "none of {tags:?} changed an ASCII glyph"
        );
        f.set_features(&[]);
        let back: Vec<_> = ascii.iter().map(|&c| f.resolve(c, REGULAR)).collect();
        assert_eq!(back, plain);
    }

    /// `font.weight` on a variable mono font (SF Mono's wght axis): heavier weights put down
    /// more ink, and bold follows at +300 without synthetic emboldening.
    #[test]
    fn variable_weight_axis_changes_ink() {
        let path = Path::new("/System/Library/Fonts/SFNSMono.ttf");
        let mut f = Fonts::new("Menlo", 28.0, None);
        let Some(fi) = f.load_path(path, 0, &[]) else {
            eprintln!("SKIP variable_weight_axis_changes_ink: SFNSMono.ttf not found");
            return;
        };
        let wght = swash::tag_from_bytes(b"wght");
        if !f.faces[fi].font().variations().any(|v| v.tag() == wght) {
            eprintln!("SKIP variable_weight_axis_changes_ink: no wght axis");
            return;
        }
        f.mono = [
            (fi, false, false),
            (fi, true, false),
            (fi, false, true),
            (fi, true, true),
        ];
        let ink = |f: &mut Fonts, style: Style| -> u64 {
            let (face, g) = f.resolve('H', style).unwrap();
            let grid = f.grid();
            let r = f.raster_cell(face, g, style, 1, &grid).unwrap();
            r.data.iter().map(|&v| v as u64).sum()
        };
        f.set_weight(Some(300.0));
        let light = ink(&mut f, REGULAR);
        f.set_weight(Some(400.0));
        let regular = ink(&mut f, REGULAR);
        f.set_weight(Some(600.0));
        let semi = ink(&mut f, REGULAR);
        assert!(
            light < regular && regular < semi,
            "{light} {regular} {semi}"
        );
        // Bold: a real 900-weight instance, not the synthetic embolden.
        let bold = Style {
            bold: true,
            italic: false,
        };
        let (bi, synth_b, _) = f.mono[1];
        assert!(!synth_b);
        assert_eq!(f.face_weight(bi), Some(900.0));
        assert!(ink(&mut f, bold) > semi);
        // reload keeps the weight.
        let fam = f.family.clone();
        f.reload(&fam, 28.0);
        assert_eq!(f.weight, Some(600.0));
    }

    #[test]
    fn ligature_runs_cache_hit_and_bound() {
        let db = system_db();
        let mut fonts = Fonts::new("Menlo", 14.0, Some(db));
        let sample: Vec<char> = "a -> b != c".chars().collect();

        // Short input skips shaping entirely.
        assert!(fonts.ligature_runs(&['a'], REGULAR).is_empty());
        assert_eq!(fonts.shape_calls, 0);

        // First call shapes and caches; second call is a cache hit.
        let _ = fonts.ligature_runs(&sample, REGULAR);
        assert_eq!(fonts.shape_calls, 1);
        let _ = fonts.ligature_runs(&sample, REGULAR);
        assert_eq!(fonts.shape_calls, 1);

        // Different style misses the cache.
        let bold = Style {
            bold: true,
            italic: false,
        };
        let _ = fonts.ligature_runs(&sample, bold);
        assert_eq!(fonts.shape_calls, 2);

        // Cache clears cleanly when hitting LIG_CACHE_MAX.
        for i in 0..LIG_CACHE_MAX {
            let s: Vec<char> = format!("x{i:04}").chars().collect();
            let _ = fonts.ligature_runs(&s, REGULAR);
        }
        assert!(fonts.lig_cache.len() <= LIG_CACHE_MAX);
        assert!(fonts.lig_cache.len() < 10);
    }

    #[test]
    fn cluster_family_emoji_is_single_color_raster_distinct_from_base() {
        let mut fonts = Fonts::new("Menlo", 28.0, None);
        if !fonts.has_color_face() {
            eprintln!("skipping cluster_family_emoji: no colour emoji font installed");
            return;
        }
        let zwj = ['\u{200d}', '👩', '\u{200d}', '👧'];
        let (face, _) = fonts
            .resolve_cluster_face('👨', &zwj, REGULAR)
            .expect("family emoji face");
        assert!(fonts.faces[face].color, "expected colour emoji face");

        let fam = fonts
            .raster_cluster('👨', &zwj, REGULAR, 2, &fonts.grid())
            .expect("family emoji raster");
        let man = fonts
            .raster_cluster('👨', &[], REGULAR, 2, &fonts.grid())
            .expect("man emoji raster");

        assert!(fam.color);
        assert!(man.color);
        let cell_w = fonts.cell.w;
        assert!(
            (fam.w as f32) >= cell_w * 1.4 && (fam.w as f32) <= cell_w * 2.2,
            "expected family emoji width ~2 cells ({}..{}), got {} (cell_w={cell_w})",
            cell_w * 1.4,
            cell_w * 2.2,
            fam.w
        );
        assert_ne!(
            fam.data, man.data,
            "family ZWJ raster should differ from base '👨' raster"
        );
    }

    /// macOS writes file names decomposed: they look the same as typed text.
    #[test]
    fn decomposed_text_looks_like_composed_text() {
        let mut fonts = Fonts::new("Menlo", 28.0, None);
        let grid = fonts.grid();
        let cases = [
            ('한', '\u{1112}', "\u{1161}\u{11ab}", 2),
            ('글', '\u{1100}', "\u{1173}\u{11af}", 2),
            ('가', '\u{1100}', "\u{1161}", 2),
            ('뷁', '\u{1107}', "\u{1170}\u{11b0}", 2),
            ('が', 'か', "\u{3099}", 2),
            ('é', 'e', "\u{301}", 1),
            ('Å', 'A', "\u{30a}", 1),
        ];
        let mut wrong = Vec::new();
        for (whole, base, marks, cells) in cases {
            let Some((face, glyph)) = fonts.resolve(whole, REGULAR) else {
                eprintln!("SKIP {whole}: no font has it");
                continue;
            };
            let want = fonts.raster_cell(face, glyph, REGULAR, cells, &grid);
            let marks: Vec<char> = marks.chars().collect();
            let got = fonts.raster_cluster(base, &marks, REGULAR, cells, &grid);
            let of = |r: &Option<Raster>| r.as_ref().map(|r| (r.left, r.top, r.w, r.h));
            if of(&want) != of(&got) || want.map(|r| r.data) != got.as_ref().map(|r| r.data.clone())
            {
                wrong.push(format!("{whole}: {:?}", of(&got)));
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    }

    #[test]
    fn cluster_combining_acute_has_ink_above_base() {
        let mut fonts = Fonts::new("Menlo", 28.0, None);
        let base_r = fonts
            .raster_cluster('e', &[], REGULAR, 1, &fonts.grid())
            .expect("'e' raster");
        let acc_r = fonts
            .raster_cluster('e', &['\u{0301}'], REGULAR, 1, &fonts.grid())
            .expect("e+U+0301 raster");

        assert!(!acc_r.color);
        assert!(
            acc_r.top > base_r.top,
            "expected accent ink above 'e' (acc.top={} > base.top={})",
            acc_r.top,
            base_r.top
        );
        assert_ne!(acc_r.data, base_r.data);
        // Confirm there is actual non-zero ink in the rows strictly above base_r.top.
        let extra_rows = (acc_r.top - base_r.top) as usize;
        let top_ink: u32 = acc_r.data[..extra_rows * acc_r.w as usize]
            .iter()
            .map(|&b| b as u32)
            .sum();
        assert!(
            top_ink > 0,
            "expected non-zero accent pixels above base 'e' top"
        );
    }

    /// Where a resolved face sits: the primary/UI faces by index, fallbacks by their rank.
    fn face_slot(f: &Fonts, r: Option<(usize, u16)>) -> Option<(String, u16)> {
        let (fi, g) = r?;
        let slot = match f.fallback.iter().position(|&x| x == fi) {
            Some(k) => format!("fallback{k}"),
            None => format!("face{fi}"),
        };
        Some((slot, g))
    }

    #[test]
    fn fallbacks_load_lazily_in_eager_order() {
        let mut lazy = Fonts::new("Menlo", 28.0, None);
        assert!(
            lazy.fallback.is_empty(),
            "no fallback file opened at startup"
        );
        assert_eq!(lazy.pending_fallback, 0);
        let primary = lazy.faces.len();
        // ASCII is in the primary face: still nothing opened.
        assert!(lazy.resolve('A', REGULAR).is_some());
        assert!(lazy.fallback.is_empty());
        let mut eager = Fonts::new("Menlo", 28.0, None);
        eager.load_all_fallbacks();
        assert_eq!(
            eager.pending_fallback,
            FALLBACK_FILES.len(),
            "every file tried"
        );
        // Faces before the fallbacks are the same in both, so `faceN` slots compare directly.
        assert_eq!(eager.faces.len() - eager.fallback.len(), primary);
        for c in [
            'A',
            'λ',
            '한',
            '日',
            '→',
            '█',
            '\u{1F600}',
            '\u{2603}',
            '\u{10FFFD}',
        ] {
            for style in [
                REGULAR,
                Style {
                    bold: true,
                    italic: false,
                },
            ] {
                let a = lazy.resolve(c, style);
                let b = eager.resolve(c, style);
                assert_eq!(
                    face_slot(&lazy, a).map(|x| x.1),
                    face_slot(&eager, b).map(|x| x.1),
                    "glyph for {c:?}"
                );
                // Fallback ranks agree (primary faces get different indices once fallbacks
                // are interleaved, so only compare fallback slots by rank).
                let (sa, sb) = (face_slot(&lazy, a), face_slot(&eager, b));
                if let (Some((x, _)), Some((y, _))) = (&sa, &sb)
                    && (x.starts_with("fallback") || y.starts_with("fallback"))
                {
                    assert_eq!(x, y, "fallback rank for {c:?}");
                }
            }
        }
        // A miss opened files only up to the one that had the glyph.
        let mut part = Fonts::new("Menlo", 28.0, None);
        if part.resolve('한', REGULAR).is_some() {
            assert!(part.pending_fallback <= FALLBACK_FILES.len());
            assert!(!part.fallback.is_empty());
        }
    }

    #[test]
    fn default_emoji_presentation_splits_emoji_from_text_symbols() {
        for c in ['😀', '🙏', '⭐', '⌚', '🚀'] {
            assert!(default_emoji_presentation(c), "{c}");
        }
        for c in ['A', '#', '©', '↔', '✔', '★', '日', '한', '┌'] {
            assert!(!default_emoji_presentation(c), "{c}");
        }
    }

    #[test]
    fn lone_emoji_prefers_colour_face() {
        let mut fonts = Fonts::new("Menlo", 14.0, None);
        if fonts.color_face_styled('😀', REGULAR).is_none() {
            eprintln!("skipping lone_emoji_prefers_colour_face: no colour emoji font installed");
            return;
        }
        let (face, _) = fonts.resolve('😀', REGULAR).expect("😀 resolves");
        assert!(fonts.faces[face].color, "😀 should use a colour face");
    }

    #[test]
    fn cluster_flag_kr_shapes_to_single_glyph() {
        let mut fonts = Fonts::new("Menlo", 28.0, None);
        if !fonts.has_color_face() {
            eprintln!("skipping cluster_flag_kr: no colour emoji font installed");
            return;
        }
        let flag = ['\u{1f1f7}'];
        let (face, _) = fonts
            .resolve_cluster_face('\u{1f1f0}', &flag, REGULAR)
            .expect("flag face");
        let f = &fonts.faces[face];
        let font = f.font();
        let mut shaper = fonts
            .shape_ctx
            .builder(font)
            .script(Script::Common)
            .size(fonts.cell.h * 0.92)
            .normalized_coords(&f.coords)
            .build();
        shaper.add_str("\u{1f1f0}\u{1f1f7}");
        let mut count = 0usize;
        let mut gid = 0u16;
        shaper.shape_with(|gc| {
            count += gc.glyphs.len();
            if let Some(g) = gc.glyphs.first() {
                gid = g.id;
            }
        });
        assert_eq!(count, 1, "expected KR flag to shape to 1 glyph");
        assert_ne!(gid, 0);

        let r = fonts
            .raster_cluster('\u{1f1f0}', &flag, REGULAR, 2, &fonts.grid())
            .expect("KR flag raster");
        assert!(r.color);
        assert!(r.w > 0 && r.h > 0);
    }

    #[test]
    fn cluster_skin_tone_and_keycap_shape_to_single_glyph() {
        let mut fonts = Fonts::new("Menlo", 28.0, None);
        if !fonts.has_color_face() {
            eprintln!("skipping cluster_skin_tone_and_keycap: no colour emoji font installed");
            return;
        }
        let wave_base = fonts
            .raster_cluster('\u{1f44b}', &[], REGULAR, 2, &fonts.grid())
            .expect("wave raster");
        let wave_tone = fonts
            .raster_cluster('\u{1f44b}', &['\u{1f3fd}'], REGULAR, 2, &fonts.grid())
            .expect("wave+tone raster");
        assert!(wave_tone.color);
        assert_ne!(wave_tone.data, wave_base.data);

        let keycap = fonts
            .raster_cluster('1', &['\u{fe0f}', '\u{20e3}'], REGULAR, 2, &fonts.grid())
            .expect("keycap 1 raster");
        assert!(keycap.color);
        assert!(keycap.w > 0 && keycap.h > 0);
        // The selector adds nothing to it.
        let plain = fonts
            .raster_cluster('1', &['\u{20e3}'], REGULAR, 2, &fonts.grid())
            .expect("keycap 1 without a selector");
        assert_eq!((keycap.left, keycap.top), (plain.left, plain.top));
        assert_eq!((keycap.w, keycap.h), (plain.w, plain.h));
        assert!(keycap.data == plain.data);
    }
}
