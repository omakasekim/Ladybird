//! Complex-script runs of one row (bidi agent; docs/bidi.md): which visual cells are drawn by
//! one shaped cluster instead of one glyph per cell. See render/text/complex.rs.

use lb_term::alacritty_terminal::term::cell::Cell;
use lb_term::bidi::RowLayout;
use lb_term::palette::Palette;
use lb_term::{CellFlags, CellView};

use crate::render::glyphs::{GlyphCache, GlyphEntry};
use crate::render::text::{Style, script_is_rtl, shaping_script};

/// A shaped cluster drawn at visual column `vis`, covering `cells` cells.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub vis: usize,
    pub cells: usize,
    pub entry: GlyphEntry,
}

/// Whether the row has any cell for run shaping: one compare per Latin cell.
#[inline]
pub fn row_has_complex(raw: &[Cell]) -> bool {
    raw.iter().any(|c| shaping_script(c.c).is_some())
}

/// Shaped spans of a row, sorted by visual column. `raw` = the row's cells (logical order),
/// `layout` = its bidi display order (None = logical).
pub fn complex_spans(
    raw: &[Cell],
    layout: Option<&RowLayout>,
    palette: &Palette,
    glyphs: &mut GlyphCache,
    out: &mut Vec<Span>,
) {
    out.clear();
    if !row_has_complex(raw) {
        return;
    }
    let n = raw.len();
    let log = |v: usize| layout.map_or(v, |l| l.logical(v));
    // Group key: script, fit, face, style, fg colour.
    let key_of = |glyphs: &mut GlyphCache, col: usize| {
        let cell = &raw[col];
        if cell.flags.intersects(
            CellFlags::WIDE_CHAR
                | CellFlags::WIDE_CHAR_SPACER
                | CellFlags::LEADING_WIDE_CHAR_SPACER
                | CellFlags::HIDDEN,
        ) {
            return None;
        }
        let (script, fit) = shaping_script(cell.c)?;
        let style = Style {
            bold: cell.flags.contains(CellFlags::BOLD),
            italic: cell.flags.contains(CellFlags::ITALIC),
        };
        let (face, _) = glyphs.fonts.resolve(cell.c, style)?;
        let (fg, _) = palette.cell_colors(&CellView::from_cell(cell));
        Some((script, fit, face, style, fg))
    };
    let mut v = 0;
    let mut items: Vec<(char, &[char])> = Vec::new();
    while v < n {
        let Some(k) = key_of(glyphs, log(v)) else {
            v += 1;
            continue;
        };
        // Extend while the key matches and the cells are neighbours in logical order too.
        let v0 = v;
        let mut prev = log(v);
        v += 1;
        while v < n {
            let col = log(v);
            if col.abs_diff(prev) != 1 || key_of(glyphs, col) != Some(k) {
                break;
            }
            prev = col;
            v += 1;
        }
        let v1 = v;
        let (script, fit, face, style, _) = k;
        let rtl = script_is_rtl(script);
        items.clear();
        let reading = |i: usize| if rtl { v1 - 1 - i } else { v0 + i };
        for i in 0..v1 - v0 {
            let cell = &raw[log(reading(i))];
            items.push((cell.c, cell.zerowidth().unwrap_or(&[])));
        }
        let clusters = glyphs.fonts.shape_cells(&items, face, script, style);
        for cl in &clusters {
            let cells = cl.cells.min(v1 - v0 - cl.start.min(v1 - v0));
            if cells == 0 {
                continue;
            }
            let vis = if rtl {
                v1 - cl.start - cells
            } else {
                v0 + cl.start
            };
            if let Some(entry) = glyphs.shaped(face, cl, style, cells as u32, fit) {
                out.push(Span { vis, cells, entry });
            }
        }
    }
    out.sort_by_key(|s| s.vis);
}
