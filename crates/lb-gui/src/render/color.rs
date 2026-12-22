//! Colour maths shared by the renderer and its tests: the sRGB transfer function, sRGB to
//! Display P3 conversion, the per-glyph background packing, and a CPU copy of the shader's
//! text coverage correction (so the GPU path can be checked against it).
//!
//! Theme colours are specified in sRGB. On a Display P3 surface every colour is converted
//! (decode, 3x3 matrix in linear light, encode) so an sRGB colour shows exactly as it would on
//! an sRGB surface: no oversaturation.

/// sRGB electro-optical transfer: encoded 0..1 to linear light.
pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Inverse of [`srgb_to_linear`]. Display P3 uses the same transfer function.
pub fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Linear sRGB (BT.709 primaries) to linear Display P3, both D65. Rows sum to 1, so greys map
/// to the same greys.
pub const SRGB_TO_P3: [[f32; 3]; 3] = [
    [0.822_462_1, 0.177_538, 0.0],
    [0.033_194_2, 0.966_805_8, 0.0],
    [0.017_082_7, 0.072_397_4, 0.910_519_9],
];

/// Linear Display P3 to linear sRGB (inverse of [`SRGB_TO_P3`]).
#[cfg_attr(not(test), allow(dead_code))]
pub const P3_TO_SRGB: [[f32; 3]; 3] = [
    [1.224_940_2, -0.224_940_2, 0.0],
    [-0.042_056_955, 1.042_056_9, 0.0],
    [-0.019_637_555, -0.078_636_05, 1.098_273_6],
];

fn mul(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

/// An sRGB-encoded colour as Display P3-encoded values (alpha untouched).
pub fn srgb_to_p3(c: [f32; 4]) -> [f32; 4] {
    let l = mul(
        &SRGB_TO_P3,
        [
            srgb_to_linear(c[0]),
            srgb_to_linear(c[1]),
            srgb_to_linear(c[2]),
        ],
    );
    [
        linear_to_srgb(l[0].clamp(0.0, 1.0)),
        linear_to_srgb(l[1].clamp(0.0, 1.0)),
        linear_to_srgb(l[2].clamp(0.0, 1.0)),
        c[3],
    ]
}

/// A Display P3-encoded colour as sRGB-encoded values (clamped to the sRGB gamut).
#[cfg_attr(not(test), allow(dead_code))]
pub fn p3_to_srgb(c: [f32; 4]) -> [f32; 4] {
    let l = mul(
        &P3_TO_SRGB,
        [
            srgb_to_linear(c[0]),
            srgb_to_linear(c[1]),
            srgb_to_linear(c[2]),
        ],
    );
    [
        linear_to_srgb(l[0].clamp(0.0, 1.0)),
        linear_to_srgb(l[1].clamp(0.0, 1.0)),
        linear_to_srgb(l[2].clamp(0.0, 1.0)),
        c[3],
    ]
}

/// Relative luminance (linear light) of an sRGB-encoded colour, BT.709 weights.
#[cfg_attr(not(test), allow(dead_code))]
pub fn luminance(c: [f32; 4]) -> f32 {
    0.2126 * srgb_to_linear(c[0]) + 0.7152 * srgb_to_linear(c[1]) + 0.0722 * srgb_to_linear(c[2])
}

/// Pack an opaque sRGB background into the glyph instance's spare float (`Inst::p[3]`):
/// `1 + 0xRRGGBB`, exact in an f32 (< 2^24 + 1). 0 means "unknown: use the frame's default".
pub fn pack_bg(c: [f32; 4]) -> f32 {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    (1 + ((q(c[0]) << 16) | (q(c[1]) << 8) | q(c[2]))) as f32
}

/// The packed background of a terminal cell: its own (possibly translucent: selection, search
/// highlights) colour over the pane's default background.
pub fn pack_cell_bg(bg: Option<[f32; 4]>, default_bg: [f32; 4]) -> f32 {
    pack_bg(bg.map_or(default_bg, |b| over(b, default_bg)))
}

/// Inverse of [`pack_bg`]; `None` for 0.
#[cfg_attr(not(test), allow(dead_code))]
pub fn unpack_bg(p: f32) -> Option<[f32; 4]> {
    if p < 0.5 {
        return None;
    }
    let v = p as u32 - 1;
    let f = |s: u32| ((v >> s) & 0xff) as f32 / 255.0;
    Some([f(16), f(8), f(0), 1.0])
}

/// `top` (straight alpha) over opaque `under`, in the same encoded space the GPU blends in.
pub fn over(top: [f32; 4], under: [f32; 4]) -> [f32; 4] {
    let a = top[3];
    [
        top[0] * a + under[0] * (1.0 - a),
        top[1] * a + under[1] * (1.0 - a),
        top[2] * a + under[2] * (1.0 - a),
        1.0,
    ]
}

/// Text blending parameters, mirrored in the shader's `Globals.text`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextTuning {
    /// false: legacy sRGB-space blending with a coverage exponent (`gamma`).
    pub linear: bool,
    /// Contrast enhancement for dark text (on light backgrounds), and for light text.
    pub contrast_dark: f32,
    pub contrast_light: f32,
}

impl TextTuning {
    /// Tuned on offscreen renders against a 4x linear-light reference (render/quality_tests.rs,
    /// numbers in docs/agents/render-v3.md): a little contrast keeps 1x dark-on-light stems
    /// from thinning (ink +9 %, SSIM 0.996 vs 0.966 for the old sRGB blend); Retina needs less.
    pub fn for_scale(scale: f32) -> TextTuning {
        let linear = std::env::var("LADYBIRD_TEXT_BLEND").map_or(true, |v| v != "srgb");
        if scale >= 1.5 {
            TextTuning {
                linear,
                contrast_dark: 0.15,
                contrast_light: 0.0,
            }
        } else {
            TextTuning {
                linear,
                contrast_dark: 0.30,
                contrast_light: 0.15,
            }
        }
    }
}

/// DirectWrite-style contrast enhancement of coverage: `k = 0` is identity, larger `k` lifts
/// partial coverage (heavier stems) while keeping 0 and 1 fixed.
#[cfg_attr(not(test), allow(dead_code))]
pub fn enhance(cov: f32, k: f32) -> f32 {
    cov * (k + 1.0) / (cov * k + 1.0)
}

/// CPU copy of the shader's linear-light text alpha: the alpha that, blended in the encoded
/// (sRGB) space the hardware uses, gives the luminance of `fg` over `bg` mixed in linear light
/// with (contrast-enhanced) coverage `cov`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn text_alpha(cov: f32, fg: [f32; 4], bg: [f32; 4], t: &TextTuning) -> f32 {
    let fl = luminance(fg);
    let bl = luminance(bg);
    let k = t.contrast_dark + (t.contrast_light - t.contrast_dark) * linear_to_srgb(fl);
    let c = enhance(cov, k.max(0.0));
    let target = bl + (fl - bl) * c;
    let fe = linear_to_srgb(fl);
    let be = linear_to_srgb(bl);
    let d = fe - be;
    let a_lin =
        ((linear_to_srgb(target) - be) / if d.abs() < 1e-6 { 1.0 } else { d }).clamp(0.0, 1.0);
    // Near-equal luminance (e.g. red on green): luminance says nothing, fall back to coverage.
    let w = ((d.abs() - 0.02) / 0.04).clamp(0.0, 1.0);
    let w = w * w * (3.0 - 2.0 * w);
    c + (a_lin - c) * w
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }

    #[test]
    fn transfer_round_trips_and_matches_known_points() {
        for i in 0..=255 {
            let v = i as f32 / 255.0;
            assert!(close(linear_to_srgb(srgb_to_linear(v)), v, 1e-5), "{v}");
        }
        // #808080 is 21.6 % linear light; 50 % linear is #bcbcbc.
        assert!(close(srgb_to_linear(128.0 / 255.0), 0.2158605, 1e-5));
        assert!(close(linear_to_srgb(0.5) * 255.0, 187.5, 0.1));
    }

    #[test]
    #[allow(clippy::needless_range_loop)]
    fn p3_matrices_are_inverse_and_keep_white_and_greys() {
        for row in 0..3 {
            assert!(close(SRGB_TO_P3[row].iter().sum::<f32>(), 1.0, 1e-5));
            for col in 0..3 {
                let mut s = 0.0;
                for k in 0..3 {
                    s += P3_TO_SRGB[row][k] * SRGB_TO_P3[k][col];
                }
                assert!(close(s, if row == col { 1.0 } else { 0.0 }, 1e-5));
            }
        }
        for v in [0.0, 0.1, 0.5, 0.8, 1.0] {
            let p = srgb_to_p3([v, v, v, 1.0]);
            for ch in &p[..3] {
                assert!(close(*ch, v, 1e-4), "grey {v} became {p:?}");
            }
        }
    }

    #[test]
    fn srgb_primaries_land_inside_p3_like_css_color_4() {
        // CSS Color 4: rgb(255 0 0) == color(display-p3 0.9175 0.2003 0.1386).
        let r = srgb_to_p3([1.0, 0.0, 0.0, 1.0]);
        assert!(
            close(r[0], 0.9175, 2e-3) && close(r[1], 0.2003, 2e-3) && close(r[2], 0.1386, 2e-3),
            "{r:?}"
        );
        // Green: color(display-p3 0.4584 0.9853 0.2983); blue: color(display-p3 0 0 0.9596).
        let g = srgb_to_p3([0.0, 1.0, 0.0, 1.0]);
        assert!(
            close(g[0], 0.4584, 2e-3) && close(g[1], 0.9853, 2e-3) && close(g[2], 0.2983, 2e-3),
            "{g:?}"
        );
        let b = srgb_to_p3([0.0, 0.0, 1.0, 1.0]);
        assert!(
            close(b[0], 0.0, 2e-3) && close(b[1], 0.0, 2e-3) && close(b[2], 0.9596, 2e-3),
            "{b:?}"
        );
        // No oversaturation: a P3 surface shows these values as the original sRGB colour.
        for c in [r, g, b] {
            let back = p3_to_srgb(c);
            assert!(back[..3].iter().all(|v| (0.0..=1.0).contains(v)));
        }
        assert!(close(p3_to_srgb(r)[0], 1.0, 1e-3) && close(p3_to_srgb(r)[1], 0.0, 2e-3));
    }

    #[test]
    fn theme_colours_round_trip_through_p3() {
        // Every built-in theme colour comes back to within 1/1000 of itself (8-bit exact).
        for t in crate::theme::builtin() {
            for hex in [
                &t.background,
                &t.foreground,
                &t.cursor,
                &t.selection,
                &t.ui.accent,
            ]
            .into_iter()
            .chain(t.ansi.iter())
            {
                let Some(c) = parse_hex(hex) else { continue };
                let back = p3_to_srgb(srgb_to_p3(c));
                for i in 0..3 {
                    assert!(close(back[i], c[i], 1e-3), "{hex}: {c:?} -> {back:?}");
                }
                // Saturation never grows: the P3 values are pulled toward the grey axis.
                let p = srgb_to_p3(c);
                let spread = |x: [f32; 4]| {
                    x[..3].iter().cloned().fold(0.0, f32::max)
                        - x[..3].iter().cloned().fold(1.0, f32::min)
                };
                assert!(spread(p) <= spread(c) + 1e-4, "{hex}");
            }
        }
    }

    fn parse_hex(s: &str) -> Option<[f32; 4]> {
        let s = s.strip_prefix('#')?;
        if s.len() < 6 {
            return None;
        }
        let v = u32::from_str_radix(&s[..6], 16).ok()?;
        Some([
            ((v >> 16) & 0xff) as f32 / 255.0,
            ((v >> 8) & 0xff) as f32 / 255.0,
            (v & 0xff) as f32 / 255.0,
            1.0,
        ])
    }

    #[test]
    fn bg_packing_is_exact() {
        assert_eq!(unpack_bg(0.0), None);
        for c in [
            [0.0, 0.0, 0.0, 1.0],
            [1.0, 1.0, 1.0, 1.0],
            [20.0 / 255.0, 21.0 / 255.0, 24.0 / 255.0, 1.0],
        ] {
            let u = unpack_bg(pack_bg(c)).unwrap();
            for i in 0..3 {
                assert!(close(u[i], c[i], 1e-6));
            }
        }
    }

    #[test]
    fn text_alpha_is_linear_light_blend() {
        let t = TextTuning {
            linear: true,
            contrast_dark: 0.0,
            contrast_light: 0.0,
        };
        let white = [1.0, 1.0, 1.0, 1.0];
        let black = [0.0, 0.0, 0.0, 1.0];
        // 50 % coverage of white on black is 50 % linear light = encoded 0.735.
        let a = text_alpha(0.5, white, black, &t);
        assert!(close(a, linear_to_srgb(0.5), 1e-4));
        // Black on white at 50 %: result is 50 % linear light again (encoded 0.735), so alpha
        // (from white toward black) is 1 - 0.735.
        let a = text_alpha(0.5, black, white, &t);
        assert!(close(1.0 - a, linear_to_srgb(0.5), 1e-4));
        // End points are exact and the curve is monotonic.
        for (fg, bg) in [(white, black), (black, white)] {
            assert!(close(text_alpha(0.0, fg, bg, &t), 0.0, 1e-6));
            assert!(close(text_alpha(1.0, fg, bg, &t), 1.0, 1e-6));
            let mut last = 0.0;
            for i in 0..=64 {
                let a = text_alpha(i as f32 / 64.0, fg, bg, &t);
                assert!(a + 1e-6 >= last);
                last = a;
            }
        }
        // Equal luminance falls back to plain coverage.
        let g = [0.5, 0.5, 0.5, 1.0];
        assert!(close(text_alpha(0.3, g, g, &t), 0.3, 1e-6));
    }

    #[test]
    fn contrast_lifts_partial_coverage_only() {
        assert!(close(enhance(0.0, 1.0), 0.0, 1e-6));
        assert!(close(enhance(1.0, 1.0), 1.0, 1e-6));
        assert!(enhance(0.5, 1.0) > 0.5);
        assert!(close(enhance(0.37, 0.0), 0.37, 1e-6));
    }
}
