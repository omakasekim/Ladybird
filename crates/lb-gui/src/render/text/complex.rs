//! Run shaping for complex scripts across cells (bidi agent; docs/bidi.md).
//!
//! The grid keeps one character per cell (wcwidth), but Arabic letters must join their
//! neighbours, Devanagari forms conjuncts and moves pre-base vowel signs, and Thai stacks marks.
//! So a run of such cells (same face, style and colour) is shaped as one string with swash, and
//! each resulting cluster is drawn into the cells its characters occupy:
//! - [`Fit::Join`] (joining scripts: Arabic, Syriac, N'Ko, Mongolian): a letter that joins a
//!   neighbour keeps its shape and the rest of its cell, on the joining side, is filled with a
//!   stretched tatweel (kashida), so the connection reaches the cell edge; a wider letter is
//!   compressed; a letter that joins nothing (alef, a final form after it) is centred;
//! - [`Fit::Exact`] (headline scripts: Devanagari, Bengali, Gurmukhi): the cluster is scaled
//!   horizontally to exactly its cells, so the headlines meet at the cell edges;
//! - [`Fit::Center`] (other Indic scripts, Thai, Lao, Tibetan, Myanmar, Khmer): shrunk only when
//!   wider than its cells, else centred.

use super::*;

/// How a shaped cluster is fitted into its cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Fit {
    Join,
    Exact,
    Center,
}

/// Scripts shaped as runs across cells (`None`: the per-cell path). Cheap for ASCII/Latin:
/// one compare.
#[inline]
pub fn shaping_script(c: char) -> Option<(Script, Fit)> {
    // Every script below lives in U+0600..U+18AF or the Arabic presentation forms: CJK, emoji
    // and symbols skip the property lookup.
    if c < '\u{0600}' || (c > '\u{18AF}' && !('\u{FB50}'..='\u{FEFF}').contains(&c)) {
        return None;
    }
    let s = c.properties().script();
    let fit = match s {
        Script::Arabic | Script::Syriac | Script::Nko | Script::Mongolian => Fit::Join,
        Script::Devanagari | Script::Bengali | Script::Gurmukhi => Fit::Exact,
        Script::Gujarati
        | Script::Oriya
        | Script::Tamil
        | Script::Telugu
        | Script::Kannada
        | Script::Malayalam
        | Script::Sinhala
        | Script::Thai
        | Script::Lao
        | Script::Tibetan
        | Script::Myanmar
        | Script::Khmer => Fit::Center,
        _ => return None,
    };
    Some((s, fit))
}

/// Scripts whose runs read right to left (their visual cells are shaped from the right).
pub fn script_is_rtl(s: Script) -> bool {
    matches!(
        s,
        Script::Arabic | Script::Syriac | Script::Nko | Script::Hebrew | Script::Thaana
    )
}

/// One shaped cluster of a run: the cells (in reading order) it covers and its glyphs.
#[derive(Clone, Debug, PartialEq)]
pub struct ShapedCluster {
    /// First cell, in reading order within the run.
    pub start: usize,
    /// Cells covered (1 for a letter, 2+ for a conjunct, a lam-alef ligature, Thai SARA AM).
    pub cells: usize,
    /// (glyph id, x from the cluster's pen, y offset), px at the terminal font size.
    pub glyphs: Vec<(u16, f32, f32)>,
    /// Sum of the glyph advances.
    pub advance: f32,
    /// Joining scripts: the cluster connects to its visual left / right neighbour.
    pub join_left: bool,
    pub join_right: bool,
}

/// Arabic-style joining: can `c` connect to the following (`next`) or preceding letter?
fn joins(c: char, next: bool) -> bool {
    use swash::text::JoiningType as J;
    let jt = c.properties().joining_type();
    // ZWJ (U+200D) is "join causing" and tatweel is dual-joining in the data.
    if c == '\u{200D}' {
        return true;
    }
    match jt {
        J::D => true,
        J::L => next,
        J::R => !next,
        _ => false,
    }
}

/// Maximum shaped runs cached in `Fonts::run_cache` before clearing.
const RUN_CACHE_MAX: usize = 2048;

impl Fonts {
    /// Shape one run of cells (reading order: `(base, zero-width marks)` per cell) in `face`.
    /// Empty when the face lacks a glyph for any of it (the caller then draws per cell).
    pub fn shape_cells(
        &mut self,
        cells: &[(char, &[char])],
        face: usize,
        script: Script,
        style: Style,
    ) -> Vec<ShapedCluster> {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut mix = |x: u32| {
            h ^= x as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        };
        for (c, zw) in cells {
            mix(*c as u32);
            for z in *zw {
                mix(*z as u32);
            }
            mix(0xFFFF_FFFF);
        }
        mix(face as u32);
        let key = (h, style);
        if let Some(c) = self.run_cache.get(&key) {
            return c.clone();
        }
        let out = self.shape_cells_uncached(cells, face, script);
        if self.run_cache.len() >= RUN_CACHE_MAX {
            self.run_cache.clear();
        }
        self.run_cache.insert(key, out.clone());
        out
    }

    fn shape_cells_uncached(
        &mut self,
        cells: &[(char, &[char])],
        face: usize,
        script: Script,
    ) -> Vec<ShapedCluster> {
        let Some(f) = self.faces.get(face) else {
            return Vec::new();
        };
        let font = f.font();
        let charmap = font.charmap();
        // AAT fonts (Geeza Pro, Baghdad: `morx`, no GSUB) only join and form lam-alef when the
        // run is declared right-to-left; GSUB fonts do either way.
        let dir = if script_is_rtl(script) {
            swash::shape::Direction::RightToLeft
        } else {
            swash::shape::Direction::LeftToRight
        };
        let mut shaper = self
            .shape_ctx
            .builder(font)
            .script(script)
            .direction(dir)
            .size(self.size)
            .normalized_coords(&f.coords)
            .build();
        // Every char of cell i is a token at offset i, so cluster ranges come out in cells.
        let tokens = cells.iter().enumerate().flat_map(|(i, (c, zw))| {
            std::iter::once(*c)
                .chain(zw.iter().copied())
                .map(move |ch| Token {
                    ch,
                    offset: i as u32,
                    len: 1,
                    info: ch.properties().into(),
                    data: 0,
                })
        });
        let mut cluster = CharCluster::new();
        let mut parser = Parser::new(script, tokens);
        while parser.next(&mut cluster) {
            cluster.map(|ch| charmap.map(ch));
            shaper.add_cluster(&cluster);
        }
        let mut out: Vec<ShapedCluster> = Vec::new();
        let mut bad = false;
        shaper.shape_with(|gc| {
            let start = gc.source.start as usize;
            let end = (gc.source.end as usize).max(start + 1);
            let mut pen = 0.0f32;
            let mut glyphs = Vec::with_capacity(gc.glyphs.len());
            for g in gc.glyphs {
                if g.id == 0 {
                    bad = true;
                }
                glyphs.push((g.id, pen + g.x, g.y));
                pen += g.advance;
            }
            // A cluster that overlaps the previous one (reordering across cells) merges.
            if let Some(last) = out.last_mut()
                && start < last.start + last.cells
            {
                let base = last.advance;
                last.glyphs
                    .extend(glyphs.iter().map(|&(id, x, y)| (id, base + x, y)));
                last.advance += pen;
                last.cells = last.cells.max(end - last.start);
                return;
            }
            out.push(ShapedCluster {
                start,
                cells: end - start,
                glyphs,
                advance: pen,
                join_left: false,
                join_right: false,
            });
        });
        if bad {
            return Vec::new();
        }
        // Which clusters connect to their neighbours (cells are in reading order; the run
        // holds only letters of this script, so its ends join nothing).
        let rtl = script_is_rtl(script);
        let joins_prev =
            |i: usize| i > 0 && joins(cells[i].0, false) && joins(cells[i - 1].0, true);
        let joins_next = |i: usize| {
            i + 1 < cells.len() && joins(cells[i].0, true) && joins(cells[i + 1].0, false)
        };
        for cl in &mut out {
            let (first, last) = (cl.start, (cl.start + cl.cells).saturating_sub(1));
            let (p, n) = (joins_prev(first), last < cells.len() && joins_next(last));
            (cl.join_left, cl.join_right) = if rtl { (n, p) } else { (p, n) };
        }
        out
    }

    /// Rasterize a shaped cluster into `cells` cells (see [`Fit`]). Same metrics and baseline
    /// as `raster_cell`; offsets relative to the first cell's left edge and the baseline.
    pub fn raster_shaped(
        &mut self,
        face: usize,
        cl: &ShapedCluster,
        style: Style,
        cells: u32,
        fit: Fit,
    ) -> Option<Raster> {
        let (_, synth_b, synth_i) = self.mono[style_index(style)];
        let is_mono_face = self.mono.iter().any(|m| m.0 == face);
        let size = self.size;
        let target = self.cell.w * cells.max(1) as f32;
        let f = self.faces.get(face)?;
        if f.color || cl.glyphs.is_empty() {
            return None;
        }
        let font = f.font();
        let adv = cl.advance.max(0.0);
        // Glyphs to draw: (id, x, y, horizontal scale).
        let mut draws: Vec<(u16, f32, f32, f32)> = Vec::with_capacity(cl.glyphs.len() + 2);
        let (sx, dx) = match fit {
            _ if adv <= 0.0 => (1.0, 0.0),
            Fit::Exact => ((target / adv).clamp(0.25, 4.0), 0.0),
            Fit::Center | Fit::Join if adv >= target => (target / adv, 0.0),
            Fit::Center => (1.0, (target - adv) / 2.0),
            Fit::Join => {
                let gap = target - adv;
                let tatweel = font.charmap().map('\u{640}');
                let tadv = font
                    .glyph_metrics(&f.coords)
                    .scale(size)
                    .advance_width(tatweel);
                let (l, r) = (cl.join_left, cl.join_right);
                let dx = match (l, r) {
                    (true, true) | (false, false) => gap / 2.0,
                    (true, false) => gap,
                    (false, true) => 0.0,
                };
                if tatweel != 0 && tadv > 0.0 {
                    // Kashida over the gap on each joining side, overlapping the letter by a
                    // little so no seam shows.
                    let mut fill = |x0: f32, w: f32| {
                        let w = w + 1.0;
                        draws.push((tatweel, x0 - 0.5, 0.0, w / tadv));
                    };
                    if l {
                        fill(0.0, dx);
                    }
                    if r {
                        fill(dx + adv, target - dx - adv);
                    }
                }
                (1.0, dx)
            }
        };
        for &(id, gx, gy) in &cl.glyphs {
            draws.push((id, dx + gx * sx, gy, sx));
        }
        let mut scaler = self
            .ctx
            .builder(font)
            .size(size)
            .hint(false)
            .normalized_coords(&f.coords)
            .build();
        let bold = style.bold && (synth_b || !is_mono_face);
        let italic = style.italic && (synth_i || !is_mono_face);
        let mut pieces = Vec::with_capacity(draws.len());
        for &(id, x, gy, sx) in &draws {
            let mut xf = Transform::scale(sx, 1.0);
            if italic {
                xf = xf.then(&Transform::skew(
                    swash::zeno::Angle::from_degrees(12.0),
                    swash::zeno::Angle::ZERO,
                ));
            }
            let ix = x.floor() as i32;
            let iy = gy.round() as i32;
            let mut render = Render::new(&[Source::Outline]);
            render.format(Format::Alpha);
            if bold {
                render.embolden((size / 24.0).max(0.5));
            }
            render.transform(Some(xf));
            render.offset(Vector::new(x - ix as f32, gy - iy as f32));
            let Some(img) = render.render(&mut scaler, id) else {
                continue;
            };
            let p = img.placement;
            if p.width == 0 || p.height == 0 {
                continue;
            }
            let data = match img.content {
                Content::SubpixelMask => collapse_subpixel(img.data),
                _ => img.data,
            };
            pieces.push(ShapedGlyphPiece {
                left: ix + p.left,
                top: iy + p.top,
                w: p.width,
                h: p.height,
                color: false,
                data,
            });
        }
        if pieces.is_empty() {
            // Only blank glyphs (ZWJ, a space mark): a transparent pixel still covers the cells.
            return Some(Raster {
                left: 0,
                top: 0,
                w: 1,
                h: 1,
                color: false,
                data: vec![0],
            });
        }
        composite_pieces(&pieces)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: Style = Style {
        bold: false,
        italic: false,
    };

    /// Lam + alef is one ligature over two cells and beh takes its joining forms, both with a
    /// GSUB font (SF Arabic) and an AAT-only one (Geeza Pro).
    #[test]
    fn arabic_joins_with_gsub_and_aat_fonts() {
        for path in [
            "/System/Library/Fonts/SFArabic.ttf",
            "/System/Library/Fonts/GeezaPro.ttc",
        ] {
            let mut f = Fonts::new("Menlo", 28.0, None);
            let Some(face) = f.load_path(Path::new(path), 0, &[]) else {
                println!("SKIP: {path} not installed");
                continue;
            };
            let iso = f.face_has(face, '\u{628}');
            let cl = f.shape_cells(
                &[('\u{644}', &[]), ('\u{627}', &[])],
                face,
                Script::Arabic,
                PLAIN,
            );
            assert_eq!(cl.len(), 1, "{path}: {cl:?}");
            assert_eq!((cl[0].start, cl[0].cells), (0, 2), "{path}");
            let cl = f.shape_cells(
                &[('\u{628}', &[]), ('\u{628}', &[]), ('\u{628}', &[])],
                face,
                Script::Arabic,
                PLAIN,
            );
            assert_eq!(cl.len(), 3, "{path}: {cl:?}");
            let ids: Vec<u16> = cl.iter().map(|c| c.glyphs[0].0).collect();
            assert!(
                ids.iter().all(|&g| g != iso),
                "{path}: initial/medial/final forms, not the isolated {iso}: {ids:?}"
            );
            assert!(ids[0] != ids[1] && ids[1] != ids[2], "{path}: {ids:?}");
            // Alone, beh keeps its isolated form.
            let cl = f.shape_cells(&[('\u{628}', &[])], face, Script::Arabic, PLAIN);
            assert_eq!(cl[0].glyphs[0].0, iso, "{path}");
        }
    }
}
