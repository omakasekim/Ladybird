//! `ui::Painter` on top of the quad renderer. Takes logical px, emits physical-px instances.

use super::glyphs::GlyphCache;
use super::text::UiWeight;
use super::{Inst, K_BORDER, K_FILL, K_LINE, K_SHADOW, NO_CLIP};
use crate::ui::{Icon, Painter, Rect, Rgba, Weight};

pub struct UiPainter<'a> {
    pub glyphs: &'a mut GlyphCache,
    pub out: &'a mut Vec<Inst>,
    pub scale: f32,
    clips: Vec<[f32; 4]>,
}

fn w2(w: Weight) -> UiWeight {
    match w {
        Weight::Regular => UiWeight::Regular,
        Weight::Medium => UiWeight::Medium,
        Weight::Bold => UiWeight::Bold,
    }
}

impl<'a> UiPainter<'a> {
    pub fn new(glyphs: &'a mut GlyphCache, out: &'a mut Vec<Inst>, scale: f32) -> UiPainter<'a> {
        UiPainter {
            glyphs,
            out,
            scale,
            clips: Vec::new(),
        }
    }

    fn clip(&self) -> [f32; 4] {
        self.clips.last().copied().unwrap_or(NO_CLIP)
    }

    fn px(&self, r: Rect) -> [f32; 4] {
        let s = self.scale;
        [r.x * s, r.y * s, r.w * s, r.h * s]
    }

    fn line(&mut self, a: (f32, f32), b: (f32, f32), width: f32, color: Rgba) {
        let s = self.scale;
        let (ax, ay, bx, by) = (a.0 * s, a.1 * s, b.0 * s, b.1 * s);
        let w = width * s;
        let pad = w + 1.0;
        let x0 = ax.min(bx) - pad;
        let y0 = ay.min(by) - pad;
        let x1 = ax.max(bx) + pad;
        let y1 = ay.max(by) + pad;
        self.out.push(Inst {
            rect: [x0, y0, x1 - x0, y1 - y0],
            uv: [ax, ay, bx, by],
            color: color.0,
            p: [0.0, w, K_LINE, 0.0],
            clip: self.clip(),
        });
    }

    fn circle(&mut self, cx: f32, cy: f32, r: f32, color: Rgba, ring: Option<f32>) {
        let rect = Rect::new(cx - r, cy - r, 2.0 * r, 2.0 * r);
        match ring {
            Some(w) => self.border(rect, r, w, color),
            None => self.rect(rect, r, color),
        }
    }
}

impl Painter for UiPainter<'_> {
    fn rect(&mut self, r: Rect, radius: f32, fill: Rgba) {
        if fill.0[3] <= 0.0 || r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let rect = self.px(r);
        self.out.push(Inst {
            rect,
            uv: [0.0; 4],
            color: fill.0,
            p: [radius * self.scale, 0.0, K_FILL, 0.0],
            clip: self.clip(),
        });
    }

    fn border(&mut self, r: Rect, radius: f32, width: f32, color: Rgba) {
        if color.0[3] <= 0.0 || width <= 0.0 {
            return;
        }
        let rect = self.px(r);
        // Keep hairlines at least one physical pixel.
        let w = (width * self.scale).max(1.0);
        self.out.push(Inst {
            rect,
            uv: [0.0; 4],
            color: color.0,
            p: [radius * self.scale, w, K_BORDER, 0.0],
            clip: self.clip(),
        });
    }

    fn shadow(&mut self, r: Rect, radius: f32, blur: f32, color: Rgba) {
        if color.0[3] <= 0.0 {
            return;
        }
        let rect = self.px(r);
        self.out.push(Inst {
            rect,
            uv: [0.0; 4],
            color: color.0,
            p: [radius * self.scale, blur * self.scale, K_SHADOW, 0.0],
            clip: self.clip(),
        });
    }

    fn text(&mut self, x: f32, y: f32, text: &str, size: f32, weight: Weight, color: Rgba) -> f32 {
        let s = self.scale;
        let px_size = size * s;
        let (asc, _) = self.glyphs.fonts.ui_metrics(px_size);
        let base = (y * s + asc).round();
        let mut pen = x * s;
        let clip = self.clip();
        let wt = w2(weight);
        for c in text.chars() {
            if c == '\n' {
                break;
            }
            // Subpixel pen (4 bins): proportional text keeps its true spacing.
            let (e, adv, gx) = self.glyphs.ui_at(c, wt, px_size, pen);
            if let Some(e) = e {
                let mut i = Inst::glyph(gx, base, &e, color.0);
                i.clip = clip;
                self.out.push(i);
            }
            pen += adv;
        }
        pen / s - x
    }

    fn measure(&mut self, text: &str, size: f32, weight: Weight) -> (f32, f32) {
        let s = self.scale;
        let px_size = size * s;
        let wt = w2(weight);
        let mut w = 0.0;
        for c in text.chars() {
            if c == '\n' {
                break;
            }
            w += self.glyphs.ui_advance(c, wt, px_size);
        }
        let (a, d) = self.glyphs.fonts.ui_metrics(px_size);
        (w / s, (a + d) / s)
    }

    fn icon(&mut self, r: Rect, icon: Icon, color: Rgba) {
        let cx = r.x + r.w / 2.0;
        let cy = r.y + r.h / 2.0;
        let u = r.w.min(r.h) / 16.0; // design grid: 16 units
        let lw = (1.5 * u).max(1.0 / self.scale);
        let p = |dx: f32, dy: f32| (cx + dx * u, cy + dy * u);
        match icon {
            Icon::Plus => {
                self.line(p(-5.0, 0.0), p(5.0, 0.0), lw, color);
                self.line(p(0.0, -5.0), p(0.0, 5.0), lw, color);
            }
            Icon::Close => {
                self.line(p(-4.0, -4.0), p(4.0, 4.0), lw, color);
                self.line(p(-4.0, 4.0), p(4.0, -4.0), lw, color);
            }
            Icon::Split => {
                self.border(
                    Rect::new(cx - 6.0 * u, cy - 5.0 * u, 12.0 * u, 10.0 * u),
                    2.0 * u,
                    lw,
                    color,
                );
                self.line(p(0.0, -5.0), p(0.0, 5.0), lw, color);
            }
            Icon::Search => {
                self.circle(cx - 1.5 * u, cy - 1.5 * u, 4.5 * u, color, Some(lw));
                self.line(p(1.8, 1.8), p(5.5, 5.5), lw, color);
            }
            Icon::Bell => {
                self.rect(
                    Rect::new(cx - 4.5 * u, cy - 4.0 * u, 9.0 * u, 8.0 * u),
                    4.0 * u,
                    color,
                );
                self.rect(
                    Rect::new(cx - 6.0 * u, cy + 2.5 * u, 12.0 * u, 1.6 * u),
                    0.8 * u,
                    color,
                );
                self.circle(cx, cy + 5.5 * u, 1.4 * u, color, None);
            }
            Icon::Gear => {
                for k in 0..6 {
                    let a = k as f32 * std::f32::consts::PI / 3.0;
                    let (s, c) = a.sin_cos();
                    self.line(p(c * 4.0, s * 4.0), p(c * 6.2, s * 6.2), lw * 1.6, color);
                }
                self.circle(cx, cy, 4.3 * u, color, Some(lw));
                self.circle(cx, cy, 1.6 * u, color, None);
            }
            Icon::Dot => self.circle(cx, cy, 3.0 * u, color, None),
            Icon::Chevron => {
                self.line(p(-2.0, -4.0), p(2.0, 0.0), lw, color);
                self.line(p(2.0, 0.0), p(-2.0, 4.0), lw, color);
            }
            Icon::Server => {
                self.border(
                    Rect::new(cx - 6.0 * u, cy - 5.5 * u, 12.0 * u, 5.0 * u),
                    1.5 * u,
                    lw,
                    color,
                );
                self.border(
                    Rect::new(cx - 6.0 * u, cy + 0.5 * u, 12.0 * u, 5.0 * u),
                    1.5 * u,
                    lw,
                    color,
                );
                self.circle(cx - 3.5 * u, cy - 3.0 * u, 0.9 * u, color, None);
                self.circle(cx - 3.5 * u, cy + 3.0 * u, 0.9 * u, color, None);
            }
            Icon::Terminal => {
                self.border(
                    Rect::new(cx - 7.0 * u, cy - 6.0 * u, 14.0 * u, 12.0 * u),
                    2.0 * u,
                    lw,
                    color,
                );
                self.line(p(-4.0, -2.0), p(-1.5, 0.5), lw, color);
                self.line(p(-1.5, 0.5), p(-4.0, 3.0), lw, color);
                self.line(p(0.5, 3.0), p(4.0, 3.0), lw, color);
            }
            Icon::Agent => {
                // A small spark: four-point star.
                self.line(p(0.0, -6.0), p(0.0, 6.0), lw, color);
                self.line(p(-6.0, 0.0), p(6.0, 0.0), lw, color);
                self.line(p(-3.5, -3.5), p(3.5, 3.5), lw * 0.8, color);
                self.line(p(-3.5, 3.5), p(3.5, -3.5), lw * 0.8, color);
            }
            Icon::Check => {
                self.line(p(-5.0, 0.5), p(-1.5, 4.0), lw, color);
                self.line(p(-1.5, 4.0), p(5.0, -4.0), lw, color);
            }
            Icon::Warn => {
                self.line(p(0.0, -6.0), p(-6.5, 5.0), lw, color);
                self.line(p(-6.5, 5.0), p(6.5, 5.0), lw, color);
                self.line(p(6.5, 5.0), p(0.0, -6.0), lw, color);
                self.line(p(0.0, -2.0), p(0.0, 1.5), lw, color);
                self.circle(cx, cy + 3.3 * u, 0.9 * u, color, None);
            }
        }
    }

    fn push_clip(&mut self, r: Rect) {
        let p = self.px(r);
        let mut c = [p[0], p[1], p[0] + p[2], p[1] + p[3]];
        if let Some(o) = self.clips.last() {
            c = [
                c[0].max(o[0]),
                c[1].max(o[1]),
                c[2].min(o[2]),
                c[3].min(o[3]),
            ];
        }
        self.clips.push(c);
    }

    fn pop_clip(&mut self) {
        self.clips.pop();
    }
}
