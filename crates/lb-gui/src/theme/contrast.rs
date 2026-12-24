//! WCAG 2.x contrast: relative luminance (sRGB transfer) and contrast ratio, plus the colour
//! used for selected text when the theme foreground would not read on the selection.

/// Body text on the selection must reach this (WCAG AA, normal text).
pub const MIN_TEXT: f32 = 4.5;
/// ANSI-coloured text on the selection must reach at least this (WCAG AA, large / UI).
pub const MIN_ANSI: f32 = 3.0;

/// Relative luminance of an sRGB colour (channels 0..1, alpha ignored).
pub fn luminance(c: [f32; 4]) -> f32 {
    lb_common::contrast::luminance(c[0], c[1], c[2])
}

/// Contrast ratio from two luminances, 1..=21.
pub use lb_common::contrast::ratio as ratio_lum;

/// WCAG contrast ratio of two opaque colours, 1..=21.
#[cfg(test)]
pub fn ratio(a: [f32; 4], b: [f32; 4]) -> f32 {
    ratio_lum(luminance(a), luminance(b))
}

/// `top` composited over the opaque `under` (a translucent selection over the background).
pub fn over(top: [f32; 4], under: [f32; 4]) -> [f32; 4] {
    let a = top[3].clamp(0.0, 1.0);
    [
        top[0] * a + under[0] * (1.0 - a),
        top[1] * a + under[1] * (1.0 - a),
        top[2] * a + under[2] * (1.0 - a),
        1.0,
    ]
}

/// The text colour for selected cells drawn in the theme foreground, on `sel` composited over
/// `bg`: `fg` when it reaches [`MIN_TEXT`], else `bg` when that does, else `fg` pushed toward
/// white or black (whichever side the selection leaves room on) just far enough to reach it.
/// Pure white or black always reaches 4.58:1 on any colour, so the result always reads.
pub fn selection_fg(fg: [f32; 4], sel: [f32; 4], bg: [f32; 4]) -> [f32; 4] {
    let s = luminance(over(sel, bg));
    if ratio_lum(luminance(fg), s) >= MIN_TEXT {
        return fg;
    }
    if ratio_lum(luminance(bg), s) >= MIN_TEXT {
        return bg;
    }
    let to = if ratio_lum(1.0, s) >= ratio_lum(0.0, s) {
        1.0
    } else {
        0.0
    };
    for i in 1..=20 {
        let k = i as f32 / 20.0;
        let c = [
            fg[0] + (to - fg[0]) * k,
            fg[1] + (to - fg[1]) * k,
            fg[2] + (to - fg[2]) * k,
            fg[3],
        ];
        if ratio_lum(luminance(c), s) >= MIN_TEXT {
            return c;
        }
    }
    [to, to, to, fg[3]]
}

/// Per-row helper for drawing selected glyphs: keeps a cell's own colour while it reads on the
/// selection and swaps in the resolved selection foreground otherwise. Caches the last answer, so
/// runs of same-coloured cells cost one comparison.
#[derive(Clone, Copy, Debug)]
pub struct SelText {
    fg: [f32; 4],
    sel_lum: f32,
    sel_fg: [f32; 4],
    last: Option<([f32; 4], [f32; 4])>,
}

impl SelText {
    pub fn new(fg: [f32; 4], sel: [f32; 4], bg: [f32; 4]) -> SelText {
        SelText {
            fg,
            sel_lum: luminance(over(sel, bg)),
            sel_fg: selection_fg(fg, sel, bg),
            last: None,
        }
    }

    /// The colour to draw a selected glyph whose own colour is `c`.
    pub fn color(&mut self, c: [f32; 4]) -> [f32; 4] {
        if let Some((k, v)) = self.last
            && k == c
        {
            return v;
        }
        let min = if c == self.fg { MIN_TEXT } else { MIN_ANSI };
        let v = if ratio_lum(luminance(c), self.sel_lum) >= min {
            c
        } else {
            self.sel_fg
        };
        self.last = Some((c, v));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::parse_hex;

    fn hex(s: &str) -> [f32; 4] {
        parse_hex(s).unwrap().0
    }

    /// A match in the list of all panes: text over its mark, on a plain and on the chosen row.
    #[test]
    fn a_marked_match_reads() {
        for theme in crate::theme::builtin() {
            let t = crate::theme::Resolved::from_theme(&theme);
            for row in [t.surface.0, over(t.selected.0, t.surface.0)] {
                let r = ratio(t.text.0, over(t.search_match.0, row));
                assert!(r >= MIN_TEXT, "{}: {r:.2}", theme.name);
            }
        }
    }

    #[test]
    fn known_ratios() {
        assert!((ratio(hex("#ffffff"), hex("#000000")) - 21.0).abs() < 1e-3);
        assert!((ratio(hex("#000000"), hex("#ffffff")) - 21.0).abs() < 1e-3);
        assert!((ratio(hex("#777777"), hex("#ffffff")) - 4.48).abs() < 0.01);
        assert!((ratio(hex("#767676"), hex("#ffffff")) - 4.54).abs() < 0.01);
        assert!((ratio(hex("#595959"), hex("#ffffff")) - 7.0).abs() < 0.02);
        assert!((ratio(hex("#123456"), hex("#123456")) - 1.0).abs() < 1e-6);
        assert!((luminance(hex("#ffffff")) - 1.0).abs() < 1e-4);
        assert!(luminance(hex("#000000")).abs() < 1e-6);
        // Pure primaries: the Rec. 709 coefficients.
        assert!((luminance(hex("#ff0000")) - 0.2126).abs() < 1e-4);
        assert!((luminance(hex("#00ff00")) - 0.7152).abs() < 1e-4);
        assert!((luminance(hex("#0000ff")) - 0.0722).abs() < 1e-4);
        // Below the linear-segment knee (10/255 ≈ 0.0392 < 0.04045).
        assert!(
            (lb_common::contrast::srgb_to_linear(10.0 / 255.0) - (10.0 / 255.0) / 12.92).abs()
                < 1e-7
        );
    }

    #[test]
    fn selection_fg_picks_the_readable_one() {
        let (fg, bg) = (hex("#e6e6e6"), hex("#101010"));
        // Dark selection: the light fg reads, keep it.
        assert_eq!(selection_fg(fg, hex("#2c3039"), bg), fg);
        // Light selection under a dark theme: switch to the background colour.
        assert_eq!(selection_fg(fg, hex("#d0d0d0"), bg), bg);
        // Neither fg nor bg reads on a mid-tone selection: fg is darkened just enough.
        let (fg2, bg2, mid) = (hex("#657b83"), hex("#fdf6e3"), hex("#eee8d5"));
        assert!(ratio(fg2, mid) < MIN_TEXT && ratio(bg2, mid) < MIN_TEXT);
        let c = selection_fg(fg2, mid, bg2);
        assert!(ratio(c, mid) >= MIN_TEXT);
        assert!(
            luminance(c) < luminance(fg2) && luminance(c) > 0.0,
            "a darker fg, not black"
        );
        // Translucent selection is composited over the background first.
        let mut sel = hex("#ffffff");
        sel[3] = 0.1;
        assert_eq!(selection_fg(fg, sel, bg), fg);
    }

    #[test]
    fn ansi_text_swaps_only_when_unreadable() {
        let (fg, bg, sel) = (hex("#e6e6e6"), hex("#101010"), hex("#d0d0d0"));
        let mut t = SelText::new(fg, sel, bg);
        // fg fails 4.5:1 on the light selection -> bg.
        assert_eq!(t.color(fg), bg);
        // Dark blue reads on the light selection: kept.
        let blue = hex("#1030a0");
        assert!(ratio(blue, sel) >= MIN_ANSI);
        assert_eq!(t.color(blue), blue);
        // Light yellow does not: swapped.
        let yellow = hex("#f0f080");
        assert_eq!(t.color(yellow), bg);
        assert_eq!(t.color(yellow), bg, "cached");
    }

    #[test]
    fn builtin_themes_selected_text_reads() {
        for t in crate::theme::builtin() {
            let r = crate::theme::Resolved::from_theme(&t);
            let sel = over(r.selection.0, r.bg.0);
            let fg = selection_fg(r.fg.0, r.selection.0, r.bg.0);
            let c = ratio(fg, sel);
            eprintln!(
                "{}: fg on selection {:.2}:1, drawn {:.2}:1",
                r.name,
                ratio(r.fg.0, sel),
                c
            );
            assert!(c >= MIN_TEXT, "{}: {c:.2}:1", r.name);
        }
        // The server's built-in themes (lb-config/themes/*.json).
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../lb-config/themes");
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect();
        files.sort();
        assert!(files.len() >= 2, "no built-in themes in {dir}");
        for f in files {
            let t: lb_proto::Theme =
                serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
            let r = crate::theme::Resolved::from_theme(&t);
            let sel = over(r.selection.0, r.bg.0);
            let fg = selection_fg(r.fg.0, r.selection.0, r.bg.0);
            let c = ratio(fg, sel);
            eprintln!(
                "{}: fg on selection {:.2}:1, drawn {:.2}:1",
                r.name,
                ratio(r.fg.0, sel),
                c
            );
            assert!(c >= MIN_TEXT, "{}: {c:.2}:1", r.name);
        }
    }
}
