//! Symbols for Legacy Computing (and its supplement): sextants, octants, wedges, eighth and
//! quarter blocks, half shades, fills and diagonal lines, as TUIs use them for pictures and
//! smooth edges. Drawn like the other cell shapes in `boxdraw.rs`: every split of a cell is at
//! the same whole pixel in every character that has it, so neighbours meet without a seam.
//!
//! The geometry follows the Unicode character names (checked against ICU's name table when the
//! tables below were generated).

use super::{Canvas, dist_to_segment, eighth};

/// A point of the cell in units of its width and height.
type P = (f32, f32);

const UL: P = (0.0, 0.0);
const UC: P = (0.5, 0.0);
const UR: P = (1.0, 0.0);
/// Upper middle: a third of the way down.
const TL: P = (0.0, 1.0 / 3.0);
const TR: P = (1.0, 1.0 / 3.0);
const ML: P = (0.0, 0.5);
const MC: P = (0.5, 0.5);
const MR: P = (1.0, 0.5);
/// Lower middle: two thirds of the way down.
const BL: P = (0.0, 2.0 / 3.0);
const BR: P = (1.0, 2.0 / 3.0);
const LL: P = (0.0, 1.0);
const LC: P = (0.5, 1.0);
const LR: P = (1.0, 1.0);

/// U+1FB3C..=U+1FB67: the corner that is filled, up to the line between two points.
#[rustfmt::skip]
const WEDGES: [(P, P, P); 44] = [
    (LL, BL, LC), // 1FB3C
    (LL, BL, LR), // 1FB3D
    (LL, TL, LC), // 1FB3E
    (LL, TL, LR), // 1FB3F
    (LL, UL, LC), // 1FB40
    (LR, TL, UC), // 1FB41
    (LR, TL, UR), // 1FB42
    (LR, BL, UC), // 1FB43
    (LR, BL, UR), // 1FB44
    (LR, LL, UC), // 1FB45
    (LR, BL, TR), // 1FB46
    (LR, LC, BR), // 1FB47
    (LR, LL, BR), // 1FB48
    (LR, LC, TR), // 1FB49
    (LR, LL, TR), // 1FB4A
    (LR, LC, UR), // 1FB4B
    (LL, UC, TR), // 1FB4C
    (LL, UL, TR), // 1FB4D
    (LL, UC, BR), // 1FB4E
    (LL, UL, BR), // 1FB4F
    (LL, UC, LR), // 1FB50
    (LL, TL, BR), // 1FB51
    (UR, BL, LC), // 1FB52
    (UR, BL, LR), // 1FB53
    (UR, TL, LC), // 1FB54
    (UR, TL, LR), // 1FB55
    (UR, UL, LC), // 1FB56
    (UL, TL, UC), // 1FB57
    (UL, TL, UR), // 1FB58
    (UL, BL, UC), // 1FB59
    (UL, BL, UR), // 1FB5A
    (UL, LL, UC), // 1FB5B
    (UL, BL, TR), // 1FB5C
    (UL, LC, BR), // 1FB5D
    (UL, LL, BR), // 1FB5E
    (UL, LC, TR), // 1FB5F
    (UL, LL, TR), // 1FB60
    (UL, LC, UR), // 1FB61
    (UR, UC, TR), // 1FB62
    (UR, UL, TR), // 1FB63
    (UR, UC, BR), // 1FB64
    (UR, UL, BR), // 1FB65
    (UR, UC, LR), // 1FB66
    (UR, TL, BR), // 1FB67
];

/// Diagonal light lines, U+1FBA0..=U+1FBAE then U+1FBD0..=U+1FBDF.
#[rustfmt::skip]
const LINES: [&[(P, P)]; 31] = [
    &[(UC, ML)], // 1FBA0
    &[(UC, MR)], // 1FBA1
    &[(ML, LC)], // 1FBA2
    &[(MR, LC)], // 1FBA3
    &[(UC, ML), (ML, LC)], // 1FBA4
    &[(UC, MR), (MR, LC)], // 1FBA5
    &[(ML, LC), (LC, MR)], // 1FBA6
    &[(ML, UC), (UC, MR)], // 1FBA7
    &[(UC, ML), (MR, LC)], // 1FBA8
    &[(UC, MR), (ML, LC)], // 1FBA9
    &[(UC, MR), (MR, LC), (LC, ML)], // 1FBAA
    &[(UC, ML), (ML, LC), (LC, MR)], // 1FBAB
    &[(ML, UC), (UC, MR), (MR, LC)], // 1FBAC
    &[(MR, UC), (UC, ML), (ML, LC)], // 1FBAD
    &[(UC, ML), (ML, LC), (LC, MR), (MR, UC)], // 1FBAE
    &[(MR, LL)], // 1FBD0
    &[(UR, ML)], // 1FBD1
    &[(UL, MR)], // 1FBD2
    &[(ML, LR)], // 1FBD3
    &[(UL, LC)], // 1FBD4
    &[(UC, LR)], // 1FBD5
    &[(UR, LC)], // 1FBD6
    &[(UC, LL)], // 1FBD7
    &[(UL, MC), (MC, UR)], // 1FBD8
    &[(UR, MC), (MC, LR)], // 1FBD9
    &[(LL, MC), (MC, LR)], // 1FBDA
    &[(UL, MC), (MC, LL)], // 1FBDB
    &[(UL, LC), (LC, UR)], // 1FBDC
    &[(UR, ML), (ML, LR)], // 1FBDD
    &[(LL, UC), (UC, LR)], // 1FBDE
    &[(UL, MR), (MR, LL)], // 1FBDF
];

pub(super) fn handles(c: char) -> bool {
    matches!(
        c,
        '\u{1FB00}'..='\u{1FB92}'
            | '\u{1FB94}'..='\u{1FBAE}'
            | '\u{1FBCE}'..='\u{1FBDF}'
            | '\u{1FBE4}'..='\u{1FBE7}'
            | '\u{1CD00}'..='\u{1CDE5}'
            | '\u{1CEA0}'
            | '\u{1CEA3}'
            | '\u{1CEA8}'
            | '\u{1CEAB}'
    )
}

/// Bits of a sextant, `1 << (number - 1)`. The code points skip the two patterns that are the
/// half blocks.
fn sextant_bits(c: char) -> u32 {
    let mut n = c as u32 - 0x1FB00 + 1;
    n += u32::from(n >= 0b01_0101);
    n += u32::from(n >= 0b10_1010);
    n
}

/// Whether an octant pattern has a character elsewhere (quadrants, quarters and halves).
fn octant_elsewhere(p: u32) -> bool {
    let quadrants = [0x05, 0x0A, 0x50, 0xA0]
        .iter()
        .all(|q| p & q == 0 || p & q == *q);
    quadrants
        || matches!(
            p,
            0x01 | 0x02 | 0x03 | 0x14 | 0x28 | 0x3F | 0x40 | 0x80 | 0xC0 | 0xFC
        )
}

/// Bits of an octant, `1 << (number - 1)`: the patterns in order, without those.
fn octant_bits(c: char) -> u32 {
    static TABLE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(|| {
        (0u32..256)
            .filter(|&p| !octant_elsewhere(p))
            .map(|p| p as u8)
            .collect()
    });
    let i = (c as usize).wrapping_sub(0x1CD00);
    t.get(i).copied().map_or(0, u32::from)
}

fn third(dim: u32, k: u32) -> u32 {
    (dim.saturating_mul(k) + 1) / 3
}

/// Fills the set cells of a grid two columns wide, bit 0 at the top left, row by row.
fn grid(canvas: &mut Canvas<'_>, bits: u32, rows: u32, split: fn(u32, u32) -> u32) {
    let mid = eighth(canvas.w, 4);
    for row in 0..rows {
        let (y0, y1) = (split(canvas.h, row), split(canvas.h, row + 1));
        for (col, (x0, x1)) in [(0, mid), (mid, canvas.w)].into_iter().enumerate() {
            if bits >> (row * 2 + col as u32) & 1 == 1 {
                canvas.fill_rect(x0, y0, x1, y1, 255);
            }
        }
    }
}

/// Eighth column or row `k` (1..=8), at least one pixel wide.
fn band(dim: u32, k: u32) -> (u32, u32) {
    let (a, b) = (eighth(dim, k - 1), eighth(dim, k));
    if b > a {
        return (a, b);
    }
    let a = a.min(dim.saturating_sub(1));
    (a, a + 1)
}

fn scaled(p: P, w: f32, h: f32) -> P {
    (p.0 * w, p.1 * h)
}

/// Which side of the line `a`..`b` a point is on.
fn side(p: P, a: P, b: P) -> f32 {
    (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)
}

/// In the triangle between the middle of the cell and one of its edges.
#[derive(Clone, Copy)]
struct Quarters {
    left: bool,
    upper: bool,
    right: bool,
    lower: bool,
}

fn quarters(canvas: &mut Canvas<'_>, q: Quarters) {
    let (w, h) = (canvas.w as f32, canvas.h as f32);
    canvas.supersample(|x, y| {
        let (u, v) = (x / w, y / h);
        match (u < v, u + v < 1.0) {
            (true, true) => q.left,
            (false, true) => q.upper,
            (false, false) => q.right,
            (true, false) => q.lower,
        }
    });
}

const HALF_SHADE: u8 = 128;

pub(super) fn rasterize(buf: &mut [u8], w: u32, h: u32, line: u32, c: char) {
    let canvas = &mut Canvas::new(buf, w, h);
    let (wf, hf) = (w as f32, h as f32);
    let (mx, my) = (eighth(w, 4), eighth(h, 4));
    let code = c as u32;
    match code {
        0x1FB00..=0x1FB3B => grid(canvas, sextant_bits(c), 3, third),
        0x1CD00..=0x1CDE5 => grid(canvas, octant_bits(c), 4, |d, k| eighth(d, k * 2)),
        // Single and paired octants with names of their own.
        0x1CEA8 => grid(canvas, 0x01, 4, |d, k| eighth(d, k * 2)),
        0x1CEAB => grid(canvas, 0x02, 4, |d, k| eighth(d, k * 2)),
        0x1CEA3 => grid(canvas, 0x40, 4, |d, k| eighth(d, k * 2)),
        0x1CEA0 => grid(canvas, 0x80, 4, |d, k| eighth(d, k * 2)),
        0x1FBE6 => grid(canvas, 0x14, 4, |d, k| eighth(d, k * 2)),
        0x1FBE7 => grid(canvas, 0x28, 4, |d, k| eighth(d, k * 2)),
        0x1FBE4 => canvas.fill_rect(eighth(w, 2), 0, eighth(w, 6), my, 255),
        0x1FBE5 => canvas.fill_rect(eighth(w, 2), my, eighth(w, 6), h, 255),
        0x1FB3C..=0x1FB67 => {
            let (corner, a, b) = WEDGES[(code - 0x1FB3C) as usize];
            let (corner, a, b) = (scaled(corner, wf, hf), scaled(a, wf, hf), scaled(b, wf, hf));
            let want = side(corner, a, b) > 0.0;
            canvas.supersample(|x, y| (side((x, y), a, b) > 0.0) == want);
        }
        0x1FB68..=0x1FB6F => {
            let one = |k: u32| {
                // Three quarters: all but the named one.
                let on = |i: u32| if code < 0x1FB6C { i != k } else { i == k };
                Quarters {
                    left: on(0),
                    upper: on(1),
                    right: on(2),
                    lower: on(3),
                }
            };
            quarters(canvas, one((code - 0x1FB68) % 4));
        }
        0x1FB9A => quarters(
            canvas,
            Quarters {
                left: false,
                upper: true,
                right: false,
                lower: true,
            },
        ),
        0x1FB9B => quarters(
            canvas,
            Quarters {
                left: true,
                upper: false,
                right: true,
                lower: false,
            },
        ),
        0x1FB70..=0x1FB75 => {
            let (a, b) = band(w, code - 0x1FB70 + 2);
            canvas.fill_rect(a, 0, b, h, 255);
        }
        0x1FB76..=0x1FB7B => {
            let (a, b) = band(h, code - 0x1FB76 + 2);
            canvas.fill_rect(0, a, w, b, 255);
        }
        // Eighths along two edges, and 🮁 with two more rows.
        0x1FB7C..=0x1FB81 => {
            let (left, right, upper, lower) = match code {
                0x1FB7C => (true, false, false, true),
                0x1FB7D => (true, false, true, false),
                0x1FB7E => (false, true, true, false),
                0x1FB7F => (false, true, false, true),
                _ => (false, false, true, true),
            };
            for (on, k) in [(left, 1), (right, 8)] {
                if on {
                    let (a, b) = band(w, k);
                    canvas.fill_rect(a, 0, b, h, 255);
                }
            }
            let inner = code == 0x1FB81;
            for (on, k) in [(upper, 1), (inner, 3), (inner, 5), (lower, 8)] {
                if on {
                    let (a, b) = band(h, k);
                    canvas.fill_rect(0, a, w, b, 255);
                }
            }
        }
        0x1FB82..=0x1FB86 => {
            let k = [2, 3, 5, 6, 7][(code - 0x1FB82) as usize];
            canvas.fill_rect(0, 0, w, eighth(h, k), 255);
        }
        0x1FB87..=0x1FB8B => {
            let k = [2, 3, 5, 6, 7][(code - 0x1FB87) as usize];
            canvas.fill_rect(eighth(w, 8 - k), 0, w, h, 255);
        }
        // Medium shade is half coverage, so its inverse is too.
        0x1FB8C => canvas.fill_rect(0, 0, mx, h, HALF_SHADE),
        0x1FB8D => canvas.fill_rect(mx, 0, w, h, HALF_SHADE),
        0x1FB8E => canvas.fill_rect(0, 0, w, my, HALF_SHADE),
        0x1FB8F => canvas.fill_rect(0, my, w, h, HALF_SHADE),
        0x1FB90..=0x1FB92 | 0x1FB94 => {
            canvas.fill_all(HALF_SHADE);
            match code {
                0x1FB91 => canvas.fill_rect(0, 0, w, my, 255),
                0x1FB92 => canvas.fill_rect(0, my, w, h, 255),
                0x1FB94 => canvas.fill_rect(mx, 0, w, h, 255),
                _ => {}
            }
        }
        0x1FB95 | 0x1FB96 => {
            for row in 0..4 {
                for col in 0..4 {
                    if (row + col) % 2 == code - 0x1FB95 {
                        canvas.fill_rect(
                            eighth(w, col * 2),
                            eighth(h, row * 2),
                            eighth(w, col * 2 + 2),
                            eighth(h, row * 2 + 2),
                            255,
                        );
                    }
                }
            }
        }
        0x1FB97 => {
            canvas.fill_rect(0, eighth(h, 2), w, my, 255);
            canvas.fill_rect(0, eighth(h, 6), w, h, 255);
        }
        0x1FB98 | 0x1FB99 => {
            // Stripes at about 45 degrees whose period divides the cell both ways, so they run
            // on through the neighbours.
            let across = 2.0;
            let down = (across * hf / wf).round().max(1.0);
            let dir = if code == 0x1FB98 { -1.0 } else { 1.0 };
            canvas
                .supersample(|x, y| (across * x / wf + dir * down * y / hf).rem_euclid(1.0) < 0.5);
        }
        0x1FB9C..=0x1FB9F => {
            let (corner, a, b) =
                [(UL, LL, UR), (UR, UL, LR), (LR, LL, UR), (LL, UL, LR)][(code - 0x1FB9C) as usize];
            let want = side(corner, a, b) > 0.0;
            canvas.supersample(|x, y| (side((x / wf, y / hf), a, b) > 0.0) == want);
            for v in canvas.buf.iter_mut() {
                *v /= 2;
            }
        }
        0x1FBA0..=0x1FBAE | 0x1FBD0..=0x1FBDF => {
            let i = if code < 0x1FBD0 {
                code - 0x1FBA0
            } else {
                code - 0x1FBD0 + 15
            };
            let half = line as f32 * 0.5;
            let segs: Vec<(P, P)> = LINES[i as usize]
                .iter()
                .map(|&(a, b)| (scaled(a, wf, hf), scaled(b, wf, hf)))
                .collect();
            canvas.supersample(|x, y| {
                segs.iter()
                    .any(|&(a, b)| dist_to_segment(x, y, a.0, a.1, b.0, b.1) <= half)
            });
        }
        0x1FBCE => canvas.fill_rect(0, 0, third(w, 2), h, 255),
        0x1FBCF => canvas.fill_rect(0, 0, third(w, 1), h, 255),
        _ => {}
    }
}
