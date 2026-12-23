//! Underline shapes. Rows are built cell by cell, so every pattern is laid out to repeat with
//! the cell: a dotted, dashed or curly line runs on through any number of cells at any cell
//! width, and stays inside the cell so the row below never paints over it.

use crate::render::text::CellMetrics;
use crate::render::{Inst, K_CURL, NO_CLIP};
use lb_term::CellFlags;

/// Adds the underline that `f` asks for under the glyph at (`x`, `y`), `cells` cells wide.
/// Returns whether there is one.
pub fn push(
    out: &mut Vec<Inst>,
    f: CellFlags,
    (x, y): (f32, f32),
    cells: usize,
    m: &CellMetrics,
    color: [f32; 4],
) -> bool {
    let t = m.underline_thick.max(1.0);
    let w = m.w * cells as f32;
    let uy = m.underline_pos;
    if f.contains(CellFlags::UNDERCURL) {
        // As tall as the room under the baseline allows, up to five strokes.
        let h = (m.h - m.baseline - 1.0).min(t * 5.0).max(t * 3.0).max(3.0);
        let top = (uy + (t - h) * 0.5).min(m.h - h).max(0.0).round();
        // Whole waves per cell, about as long as they are high twice over.
        let waves = (m.w / (h * 2.2)).round().max(1.0);
        out.push(Inst {
            rect: [x, y + top, w, h],
            uv: [0.0; 4],
            color,
            p: [m.w / waves, t, K_CURL, 0.0],
            clip: NO_CLIP,
        });
    } else if f.contains(CellFlags::DOUBLE_UNDERLINE) {
        // A stroke, a gap as thick, a stroke.
        let low = (uy + t).min(m.h - t);
        out.push(Inst::fill(x, y + low - t * 2.0, w, t, color));
        out.push(Inst::fill(x, y + low, w, t, color));
    } else if f.contains(CellFlags::DOTTED_UNDERLINE) {
        let per_cell = (m.w / (t * 2.0)).round().max(1.0) as usize;
        let step = m.w / per_cell as f32;
        for i in 0..per_cell * cells {
            let mut dot = Inst::fill(x + (i as f32 * step).round(), y + uy, t, t, color);
            if t >= 3.0 {
                dot.p[0] = t * 0.5;
            }
            out.push(dot);
        }
    } else if f.contains(CellFlags::DASHED_UNDERLINE) {
        let dash = (m.w * 0.6).round().max(1.0);
        let lead = ((m.w - dash) * 0.5).floor();
        for i in 0..cells {
            let dx = i as f32 * m.w + lead;
            out.push(Inst::fill(x + dx, y + uy, dash, t, color));
        }
    } else if f.contains(CellFlags::UNDERLINE) {
        out.push(Inst::fill(x, y + uy, w, t, color));
    } else {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics(w: f32, h: f32, t: f32) -> CellMetrics {
        let baseline = (h * 0.78).round();
        CellMetrics {
            w,
            h,
            baseline,
            underline_pos: (baseline + t + 1.0).min(h - t),
            underline_thick: t,
            strike_pos: (h * 0.5).round(),
        }
    }

    fn sizes() -> Vec<CellMetrics> {
        let mut v = Vec::new();
        for (w, h, t) in [
            (7.0, 15.0, 1.0),
            (8.0, 17.0, 1.0),
            (9.0, 18.0, 1.0),
            (12.0, 25.0, 1.0),
            (13.0, 27.0, 2.0),
            (17.0, 35.0, 2.0),
            (31.0, 62.0, 4.0),
        ] {
            v.push(metrics(w, h, t));
        }
        v
    }

    /// Covered pixel columns of a style drawn under `n` single cells.
    fn columns(m: &CellMetrics, f: CellFlags, n: usize) -> Vec<bool> {
        let mut out = Vec::new();
        for i in 0..n {
            push(&mut out, f, (i as f32 * m.w, 0.0), 1, m, [1.0; 4]);
        }
        let mut cols = vec![false; m.w as usize * n];
        for i in &out {
            let (a, b) = (i.rect[0] as usize, (i.rect[0] + i.rect[2]) as usize);
            cols[a..b].fill(true);
        }
        cols
    }

    #[test]
    fn patterns_run_on_through_the_cells() {
        for m in sizes() {
            for f in [CellFlags::DOTTED_UNDERLINE, CellFlags::DASHED_UNDERLINE] {
                let cols = columns(&m, f, 6);
                // Lengths of the gaps and strokes away from the ends.
                let mut runs: Vec<(bool, usize)> = Vec::new();
                for &c in &cols {
                    match runs.last_mut() {
                        Some((v, n)) if *v == c => *n += 1,
                        _ => runs.push((c, 1)),
                    }
                }
                let inner = &runs[1..runs.len() - 1];
                for on in [true, false] {
                    let n: Vec<usize> = inner.iter().filter(|r| r.0 == on).map(|r| r.1).collect();
                    let (lo, hi) = (n.iter().min().unwrap(), n.iter().max().unwrap());
                    assert!(hi - lo <= 1, "{f:?} at {}: uneven {n:?}", m.w);
                }
            }
        }
    }

    #[test]
    fn a_wide_cell_matches_two_narrow_ones() {
        for m in sizes() {
            for f in [
                CellFlags::UNDERLINE,
                CellFlags::DOUBLE_UNDERLINE,
                CellFlags::DOTTED_UNDERLINE,
                CellFlags::DASHED_UNDERLINE,
            ] {
                let mut wide = Vec::new();
                push(&mut wide, f, (0.0, 0.0), 2, &m, [1.0; 4]);
                let mut cols = vec![false; m.w as usize * 2];
                for i in &wide {
                    cols[i.rect[0] as usize..(i.rect[0] + i.rect[2]) as usize].fill(true);
                }
                assert_eq!(cols, columns(&m, f, 2), "{f:?} at {}", m.w);
            }
        }
    }

    #[test]
    fn every_style_stays_in_its_cell_and_double_keeps_its_gap() {
        for m in sizes() {
            for f in [
                CellFlags::UNDERLINE,
                CellFlags::DOUBLE_UNDERLINE,
                CellFlags::UNDERCURL,
                CellFlags::DOTTED_UNDERLINE,
                CellFlags::DASHED_UNDERLINE,
            ] {
                let mut out = Vec::new();
                assert!(push(&mut out, f, (0.0, 0.0), 1, &m, [1.0; 4]));
                for i in &out {
                    assert!(
                        i.rect[1] >= 0.0 && i.rect[1] + i.rect[3] <= m.h,
                        "{f:?} at {}x{}: {:?}",
                        m.w,
                        m.h,
                        i.rect
                    );
                }
                if f == CellFlags::DOUBLE_UNDERLINE {
                    let gap = out[1].rect[1] - (out[0].rect[1] + out[0].rect[3]);
                    assert_eq!(gap, m.underline_thick);
                }
                if f == CellFlags::UNDERCURL {
                    // A whole number of waves per cell.
                    let waves = m.w / out[0].p[0];
                    assert!((waves - waves.round()).abs() < 1e-3);
                }
            }
        }
        assert!(!push(
            &mut Vec::new(),
            CellFlags::BOLD,
            (0.0, 0.0),
            1,
            &sizes()[0],
            [1.0; 4]
        ));
    }
}
