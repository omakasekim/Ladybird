//! Offscreen PNG painter implementing `crate::ui::Painter` via `tiny-skia`.
//! Used for visual checks of the chrome without a window or GPU.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Mask, Paint, Path as SkPath, PathBuilder, Pixmap,
    PremultipliedColorU8, Stroke, Transform,
};

use crate::chrome::Chrome;
use crate::model::AppState;
use crate::render::mono;
use crate::render::text::{Fonts, Raster, UiWeight};
use crate::theme::Resolved;
use crate::ui::{Icon, Input, Painter, Rect, Rgba, Weight};

/// Number of expanding layers used to approximate a blurred drop shadow.
const SHADOW_LAYERS: usize = 8;
/// Cubic Bezier control-point factor for a quarter circle: `4 * (sqrt(2) - 1) / 3`.
const CIRCLE_K: f32 = 0.552_284_8;

fn shared_system_db() -> Arc<fontdb::Database> {
    static DB: OnceLock<Arc<fontdb::Database>> = OnceLock::new();
    DB.get_or_init(crate::render::text::system_db).clone()
}

fn to_ui_weight(w: Weight) -> UiWeight {
    match w {
        Weight::Regular | Weight::Mono => UiWeight::Regular,
        Weight::Medium => UiWeight::Medium,
        Weight::Bold | Weight::MonoBold => UiWeight::Bold,
    }
}

fn to_color(c: Rgba) -> Option<Color> {
    Color::from_rgba(
        c.0[0].clamp(0.0, 1.0),
        c.0[1].clamp(0.0, 1.0),
        c.0[2].clamp(0.0, 1.0),
        c.0[3].clamp(0.0, 1.0),
    )
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<SkPath> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = radius.max(0.0).min(w * 0.5).min(h * 0.5);
    if r <= 0.01 {
        return tiny_skia::Rect::from_xywh(x, y, w, h).map(PathBuilder::from_rect);
    }
    let k = r * CIRCLE_K;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn circle_path(cx: f32, cy: f32, r: f32) -> Option<SkPath> {
    if r <= 0.0 {
        return None;
    }
    PathBuilder::from_circle(cx, cy, r)
}

fn line_path(ax: f32, ay: f32, bx: f32, by: f32) -> Option<SkPath> {
    let mut pb = PathBuilder::new();
    pb.move_to(ax, ay);
    pb.line_to(bx, by);
    pb.finish()
}

fn blend_premul(dst: &mut PremultipliedColorU8, sr: f32, sg: f32, sb: f32, sa: f32) {
    let sa = sa.clamp(0.0, 1.0);
    if sa <= 0.0 {
        return;
    }
    let da = dst.alpha() as f32 / 255.0;
    let dr = dst.red() as f32 / 255.0;
    let dg = dst.green() as f32 / 255.0;
    let db = dst.blue() as f32 / 255.0;
    let inv = 1.0 - sa;
    let out_a = (sa + da * inv).clamp(0.0, 1.0);
    let out_r = (sr + dr * inv).clamp(0.0, out_a);
    let out_g = (sg + dg * inv).clamp(0.0, out_a);
    let out_b = (sb + db * inv).clamp(0.0, out_a);
    let a8 = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
    let r8 = (out_r * 255.0).round().clamp(0.0, a8 as f32) as u8;
    let g8 = (out_g * 255.0).round().clamp(0.0, a8 as f32) as u8;
    let b8 = (out_b * 255.0).round().clamp(0.0, a8 as f32) as u8;
    if let Some(px) = PremultipliedColorU8::from_rgba(r8, g8, b8, a8) {
        *dst = px;
    }
}

/// CPU-side `Painter` backed by a `tiny_skia::Pixmap` and the real `Fonts` rasterizer.
pub struct PngPainter {
    pix: Pixmap,
    scale: f32,
    fonts: Fonts,
    clips: Vec<Mask>,
}

impl PngPainter {
    /// Creates a transparent canvas of `w x h` logical pixels at `scale` device px/logical px.
    pub fn new(w: f32, h: f32, scale: f32) -> Self {
        let scale = if scale > 0.0 { scale } else { 1.0 };
        let pw = (w * scale).round().max(1.0) as u32;
        let ph = (h * scale).round().max(1.0) as u32;
        let pix = Pixmap::new(pw, ph)
            .or_else(|| Pixmap::new(1, 1))
            .unwrap_or_else(|| unreachable!("1x1 pixmap allocation failed"));
        let db = if cfg!(target_os = "macos") {
            None
        } else {
            Some(shared_system_db())
        };
        let fonts = Fonts::new("Menlo", 13.0 * scale, db);
        Self {
            pix,
            scale,
            fonts,
            clips: Vec::new(),
        }
    }

    pub fn pixmap(&self) -> &Pixmap {
        &self.pix
    }

    /// Saves the rendered image as a PNG file, creating parent directories if needed.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = self
            .pix
            .encode_png()
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        std::fs::write(path, bytes)
    }

    fn fill_path_color(&mut self, path: &SkPath, color: Rgba) {
        let Some(c) = to_color(color) else {
            return;
        };
        let paint = Paint {
            shader: tiny_skia::Shader::SolidColor(c),
            anti_alias: true,
            ..Default::default()
        };
        self.pix.fill_path(
            path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            self.clips.last(),
        );
    }

    fn stroke_path_color(&mut self, path: &SkPath, width: f32, color: Rgba, round: bool) {
        if width <= 0.0 {
            return;
        }
        let Some(c) = to_color(color) else {
            return;
        };
        let paint = Paint {
            shader: tiny_skia::Shader::SolidColor(c),
            anti_alias: true,
            ..Default::default()
        };
        let stroke = Stroke {
            width,
            line_cap: if round { LineCap::Round } else { LineCap::Butt },
            line_join: if round {
                LineJoin::Round
            } else {
                LineJoin::Miter
            },
            ..Default::default()
        };
        self.pix.stroke_path(
            path,
            &paint,
            &stroke,
            Transform::identity(),
            self.clips.last(),
        );
    }

    fn stroke_line(&mut self, a: (f32, f32), b: (f32, f32), width: f32, color: Rgba) {
        if let Some(path) = line_path(a.0, a.1, b.0, b.1) {
            self.stroke_path_color(&path, width, color, true);
        }
    }

    fn draw_circle(&mut self, cx: f32, cy: f32, r: f32, color: Rgba, ring: Option<f32>) {
        let Some(path) = circle_path(cx, cy, r) else {
            return;
        };
        match ring {
            Some(w) => self.stroke_path_color(&path, w, color, true),
            None => self.fill_path_color(&path, color),
        }
    }

    fn blit_raster(&mut self, dst_x: i32, dst_y: i32, raster: &Raster, color: Rgba) {
        let pw = self.pix.width() as i32;
        let ph = self.pix.height() as i32;
        let sr = color.0[0].clamp(0.0, 1.0);
        let sg = color.0[1].clamp(0.0, 1.0);
        let sb = color.0[2].clamp(0.0, 1.0);
        let sa = color.0[3].clamp(0.0, 1.0);
        if sa <= 0.0 || raster.w == 0 || raster.h == 0 {
            return;
        }
        let clip_data = self.clips.last().map(Mask::data);
        let pixels = self.pix.pixels_mut();
        for gy in 0..raster.h as i32 {
            let py = dst_y + gy;
            if py < 0 || py >= ph {
                continue;
            }
            for gx in 0..raster.w as i32 {
                let px = dst_x + gx;
                if px < 0 || px >= pw {
                    continue;
                }
                let pidx = (py as usize) * (pw as usize) + (px as usize);
                let clip_a = match clip_data {
                    Some(mask) => mask[pidx] as f32 / 255.0,
                    None => 1.0,
                };
                if clip_a <= 0.0 {
                    continue;
                }
                if raster.color {
                    let gi = ((gy as usize) * (raster.w as usize) + (gx as usize)) * 4;
                    if gi + 3 >= raster.data.len() {
                        continue;
                    }
                    let mul = sa * clip_a / 255.0;
                    let r = raster.data[gi] as f32 * mul;
                    let g = raster.data[gi + 1] as f32 * mul;
                    let b = raster.data[gi + 2] as f32 * mul;
                    let a = raster.data[gi + 3] as f32 * mul;
                    blend_premul(&mut pixels[pidx], r, g, b, a);
                } else {
                    let gi = (gy as usize) * (raster.w as usize) + (gx as usize);
                    if gi >= raster.data.len() {
                        continue;
                    }
                    let cov = raster.data[gi] as f32 / 255.0;
                    let a = sa * cov * clip_a;
                    blend_premul(&mut pixels[pidx], sr * a, sg * a, sb * a, a);
                }
            }
        }
    }
}

impl Painter for PngPainter {
    fn rect(&mut self, r: Rect, radius: f32, fill: Rgba) {
        if fill.0[3] <= 0.0 || r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let s = self.scale;
        if let Some(path) = rounded_rect_path(r.x * s, r.y * s, r.w * s, r.h * s, radius * s) {
            self.fill_path_color(&path, fill);
        }
    }

    fn border(&mut self, r: Rect, radius: f32, width: f32, color: Rgba) {
        if color.0[3] <= 0.0 || width <= 0.0 || r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let s = self.scale;
        // Keep hairlines at least one physical pixel, matching UiPainter.
        let w = (width * s).max(1.0);
        let half = w * 0.5;
        let ix = r.x * s + half;
        let iy = r.y * s + half;
        let iw = (r.w * s - w).max(0.0);
        let ih = (r.h * s - w).max(0.0);
        let ir = (radius * s - half).max(0.0);
        if let Some(path) = rounded_rect_path(ix, iy, iw, ih, ir) {
            self.stroke_path_color(&path, w, color, false);
        }
    }

    fn shadow(&mut self, r: Rect, radius: f32, blur: f32, color: Rgba) {
        if color.0[3] <= 0.0 || blur <= 0.0 || r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let s = self.scale;
        let blur_px = blur * s;
        let rx = r.x * s;
        let ry = r.y * s;
        let rw = r.w * s;
        let rh = r.h * s;
        let rad = radius * s;
        // Draw from outermost to innermost with increasing alpha to approximate a soft blur.
        for i in (0..SHADOW_LAYERS).rev() {
            let t = (i + 1) as f32 / SHADOW_LAYERS as f32;
            let spread = blur_px * t * 0.65;
            let falloff = 1.0 - t * 0.8;
            let alpha = color.0[3] * 0.18 * falloff;
            let layer_color = Rgba([color.0[0], color.0[1], color.0[2], alpha]);
            if let Some(path) = rounded_rect_path(
                rx - spread,
                ry - spread,
                rw + 2.0 * spread,
                rh + 2.0 * spread,
                rad + spread,
            ) {
                self.fill_path_color(&path, layer_color);
            }
        }
    }

    fn text(&mut self, x: f32, y: f32, text: &str, size: f32, weight: Weight, color: Rgba) -> f32 {
        let s = self.scale;
        let px_size = size * s;
        let (asc, _) = self.fonts.ui_metrics(px_size);
        let base = (y * s + asc).round() as i32;
        if weight.is_mono() {
            let grid = self.fonts.grid_at(px_size);
            let x0 = (x * s).round();
            let mut col = 0usize;
            for c in mono::clusters(text) {
                if c.text == "\n" {
                    break;
                }
                let bold = weight == Weight::MonoBold;
                if let Some(r) = self.fonts.raster_mono(c.text, c.cells as u32, bold, &grid) {
                    let gx = (x0 + col as f32 * grid.cell.w) as i32;
                    self.blit_raster(gx + r.left, base - r.top, &r, color);
                }
                col += c.cells;
            }
            return col as f32 * grid.cell.w / s;
        }
        let mut pen = x * s;
        let wt = to_ui_weight(weight);
        for c in text.chars() {
            if c == '\n' {
                break;
            }
            match self.fonts.ui_glyph(c, wt) {
                Some((face, g)) => {
                    let adv = self.fonts.advance(face, g, px_size);
                    if let Some(raster) = self.fonts.raster_ui(face, g, px_size, 0.0) {
                        let dst_x = pen.round() as i32 + raster.left;
                        let dst_y = base - raster.top;
                        self.blit_raster(dst_x, dst_y, &raster, color);
                    }
                    pen += adv;
                }
                None => {
                    pen += px_size * 0.5;
                }
            }
        }
        pen / s - x
    }

    fn measure(&mut self, text: &str, size: f32, weight: Weight) -> (f32, f32) {
        let s = self.scale;
        let px_size = size * s;
        let wt = to_ui_weight(weight);
        let mut w = 0.0;
        if weight.is_mono() {
            let line = text.split('\n').next().unwrap_or_default();
            w = mono::cells(line) as f32 * self.fonts.grid_at(px_size).cell.w;
        } else {
            for c in text.chars() {
                if c == '\n' {
                    break;
                }
                w += match self.fonts.ui_glyph(c, wt) {
                    Some((face, g)) => self.fonts.advance(face, g, px_size),
                    None => px_size * 0.5,
                };
            }
        }
        let (a, d) = self.fonts.ui_metrics(px_size);
        (w / s, (a + d) / s)
    }

    fn icon(&mut self, r: Rect, icon: Icon, color: Rgba) {
        let s = self.scale;
        let cx = (r.x + r.w * 0.5) * s;
        let cy = (r.y + r.h * 0.5) * s;
        let u = r.w.min(r.h) * s / 16.0;
        let lw = (1.5 * u).max(1.0);
        let p = |dx: f32, dy: f32| (cx + dx * u, cy + dy * u);
        match icon {
            Icon::Plus => {
                self.stroke_line(p(-5.0, 0.0), p(5.0, 0.0), lw, color);
                self.stroke_line(p(0.0, -5.0), p(0.0, 5.0), lw, color);
            }
            Icon::Close => {
                self.stroke_line(p(-4.0, -4.0), p(4.0, 4.0), lw, color);
                self.stroke_line(p(-4.0, 4.0), p(4.0, -4.0), lw, color);
            }
            Icon::Split => {
                if let Some(path) =
                    rounded_rect_path(cx - 6.0 * u, cy - 5.0 * u, 12.0 * u, 10.0 * u, 2.0 * u)
                {
                    self.stroke_path_color(&path, lw, color, true);
                }
                self.stroke_line(p(0.0, -5.0), p(0.0, 5.0), lw, color);
            }
            Icon::Search => {
                self.draw_circle(cx - 1.5 * u, cy - 1.5 * u, 4.5 * u, color, Some(lw));
                self.stroke_line(p(1.8, 1.8), p(5.5, 5.5), lw, color);
            }
            Icon::Bell => {
                // Bell outline: dome + brim + clapper.
                let mut pb = PathBuilder::new();
                let top_y = cy - 5.5 * u;
                let base_y = cy + 3.0 * u;
                pb.move_to(cx - 5.5 * u, base_y);
                pb.line_to(cx - 4.2 * u, base_y - 3.5 * u);
                pb.cubic_to(
                    cx - 4.2 * u,
                    top_y + 0.5 * u,
                    cx - 2.0 * u,
                    top_y,
                    cx,
                    top_y,
                );
                pb.cubic_to(
                    cx + 2.0 * u,
                    top_y,
                    cx + 4.2 * u,
                    top_y + 0.5 * u,
                    cx + 4.2 * u,
                    base_y - 3.5 * u,
                );
                pb.line_to(cx + 5.5 * u, base_y);
                pb.close();
                if let Some(path) = pb.finish() {
                    self.stroke_path_color(&path, lw, color, true);
                }
                self.draw_circle(cx, cy + 5.0 * u, 1.2 * u, color, None);
            }
            Icon::Gear => {
                for k in 0..6 {
                    let a = k as f32 * std::f32::consts::PI / 3.0;
                    let (sn, cs) = a.sin_cos();
                    self.stroke_line(
                        p(cs * 4.0, sn * 4.0),
                        p(cs * 6.2, sn * 6.2),
                        lw * 1.6,
                        color,
                    );
                }
                self.draw_circle(cx, cy, 4.3 * u, color, Some(lw));
                self.draw_circle(cx, cy, 1.6 * u, color, None);
            }
            Icon::Dot => {
                self.draw_circle(cx, cy, 3.0 * u, color, None);
            }
            Icon::Chevron => {
                self.stroke_line(p(-2.0, -4.0), p(2.0, 0.0), lw, color);
                self.stroke_line(p(2.0, 0.0), p(-2.0, 4.0), lw, color);
            }
            Icon::Server => {
                if let Some(path) =
                    rounded_rect_path(cx - 6.0 * u, cy - 5.5 * u, 12.0 * u, 5.0 * u, 1.5 * u)
                {
                    self.stroke_path_color(&path, lw, color, true);
                }
                if let Some(path) =
                    rounded_rect_path(cx - 6.0 * u, cy + 0.5 * u, 12.0 * u, 5.0 * u, 1.5 * u)
                {
                    self.stroke_path_color(&path, lw, color, true);
                }
                self.draw_circle(cx - 3.5 * u, cy - 3.0 * u, 0.9 * u, color, None);
                self.draw_circle(cx - 3.5 * u, cy + 3.0 * u, 0.9 * u, color, None);
            }
            Icon::Terminal => {
                if let Some(path) =
                    rounded_rect_path(cx - 7.0 * u, cy - 6.0 * u, 14.0 * u, 12.0 * u, 2.0 * u)
                {
                    self.stroke_path_color(&path, lw, color, true);
                }
                self.stroke_line(p(-4.0, -2.0), p(-1.5, 0.5), lw, color);
                self.stroke_line(p(-1.5, 0.5), p(-4.0, 3.0), lw, color);
                self.stroke_line(p(0.5, 3.0), p(4.0, 3.0), lw, color);
            }
            Icon::Agent => {
                self.stroke_line(p(0.0, -6.0), p(0.0, 6.0), lw, color);
                self.stroke_line(p(-6.0, 0.0), p(6.0, 0.0), lw, color);
                self.stroke_line(p(-3.5, -3.5), p(3.5, 3.5), lw * 0.8, color);
                self.stroke_line(p(-3.5, 3.5), p(3.5, -3.5), lw * 0.8, color);
            }
            Icon::Check => {
                self.stroke_line(p(-5.0, 0.5), p(-1.5, 4.0), lw, color);
                self.stroke_line(p(-1.5, 4.0), p(5.0, -4.0), lw, color);
            }
            Icon::Warn => {
                self.stroke_line(p(0.0, -6.0), p(-6.5, 5.0), lw, color);
                self.stroke_line(p(-6.5, 5.0), p(6.5, 5.0), lw, color);
                self.stroke_line(p(6.5, 5.0), p(0.0, -6.0), lw, color);
                self.stroke_line(p(0.0, -2.0), p(0.0, 1.5), lw, color);
                self.draw_circle(cx, cy + 3.3 * u, 0.9 * u, color, None);
            }
        }
    }

    fn push_clip(&mut self, r: Rect) {
        let s = self.scale;
        let pw = self.pix.width();
        let ph = self.pix.height();
        let path = tiny_skia::Rect::from_xywh(r.x * s, r.y * s, r.w * s, r.h * s)
            .map(PathBuilder::from_rect);
        let Some(mut mask) = Mask::new(pw, ph) else {
            return;
        };
        if let Some(prev) = self.clips.last() {
            mask.data_mut().copy_from_slice(prev.data());
            if let Some(p) = path {
                mask.intersect_path(&p, FillRule::Winding, false, Transform::identity());
            } else {
                mask.clear();
            }
        } else if let Some(p) = path {
            mask.fill_path(&p, FillRule::Winding, false, Transform::identity());
        }
        self.clips.push(mask);
    }

    fn pop_clip(&mut self) {
        self.clips.pop();
    }
}

/// Renders the chrome into an offscreen `PngPainter` filled with the theme terminal background.
pub fn render_chrome(w: f32, h: f32, state: &AppState, input: &Input) -> PngPainter {
    render_with(&mut Chrome::default(), w, h, state, input)
}

/// Like [`render_chrome`] with a caller-owned `Chrome`, so state carried across frames
/// (selection, scroll, recents, toasts) can be set up by drawing earlier frames.
pub fn render_with(
    chrome: &mut Chrome,
    w: f32,
    h: f32,
    state: &AppState,
    input: &Input,
) -> PngPainter {
    let scale = if state.scale > 0.0 { state.scale } else { 2.0 };
    let mut painter = PngPainter::new(w, h, scale);
    let resolved = Resolved::from_theme(&state.theme);
    painter.rect(Rect::new(0.0, 0.0, w, h), 0.0, resolved.bg);
    let layout = chrome.layout(Rect::new(0.0, 0.0, w, h), state);
    let _ = chrome.draw(&mut painter, input, state, &layout);
    painter
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::testing::fixture;
    use std::path::PathBuf;

    fn px(p: &PngPainter, x: u32, y: u32) -> (u8, u8, u8, u8) {
        let c = p.pixmap().pixel(x, y).unwrap();
        (c.red(), c.green(), c.blue(), c.alpha())
    }

    #[test]
    fn rect_clip_and_text_coverage() {
        let mut p = PngPainter::new(60.0, 40.0, 2.0);
        let red = Rgba([1.0, 0.0, 0.0, 1.0]);
        p.rect(Rect::new(5.0, 5.0, 10.0, 10.0), 0.0, red);
        // At 2x scale, (5,5)-(15,15) maps to device px [10,30) x [10,30).
        assert_eq!(px(&p, 15, 15), (255, 0, 0, 255));
        assert_eq!(px(&p, 5, 5), (0, 0, 0, 0));
        assert_eq!(px(&p, 35, 35), (0, 0, 0, 0));

        // Clipped rect is cut at the clip boundary.
        let green = Rgba([0.0, 1.0, 0.0, 1.0]);
        p.push_clip(Rect::new(20.0, 5.0, 5.0, 10.0));
        p.rect(Rect::new(20.0, 5.0, 20.0, 10.0), 0.0, green);
        p.pop_clip();
        assert_eq!(px(&p, 44, 20), (0, 255, 0, 255));
        assert_eq!(px(&p, 55, 20), (0, 0, 0, 0));

        // Nested clip intersection.
        let blue = Rgba([0.0, 0.0, 1.0, 1.0]);
        p.push_clip(Rect::new(0.0, 20.0, 20.0, 10.0));
        p.push_clip(Rect::new(10.0, 20.0, 20.0, 10.0));
        p.rect(Rect::new(0.0, 20.0, 30.0, 10.0), 0.0, blue);
        p.pop_clip();
        p.pop_clip();
        assert_eq!(px(&p, 10, 50), (0, 0, 0, 0));
        assert_eq!(px(&p, 30, 50), (0, 0, 255, 255));
        assert_eq!(px(&p, 50, 50), (0, 0, 0, 0));

        // Text measurement and non-zero pixel coverage on a clean canvas.
        let mut tp = PngPainter::new(80.0, 30.0, 2.0);
        let (mw, mh) = tp.measure("Hello", 13.0, Weight::Regular);
        assert!(mw > 0.0, "measured width should be > 0, got {mw}");
        assert!(mh > 0.0, "measured height should be > 0, got {mh}");
        let adv = tp.text(
            2.0,
            4.0,
            "Hello",
            13.0,
            Weight::Regular,
            Rgba([1.0, 1.0, 1.0, 1.0]),
        );
        assert!(
            (adv - mw).abs() < 0.01,
            "drawn advance {adv} should match measured width {mw}"
        );
        let text_cov = (0..60u32)
            .flat_map(|y| (0..160u32).map(move |x| (x, y)))
            .filter(|&(x, y)| px(&tp, x, y).3 > 0)
            .count();
        assert!(text_cov > 0, "expected non-zero text coverage");

        // Text respects the clip mask.
        let mut cp = PngPainter::new(80.0, 30.0, 2.0);
        cp.push_clip(Rect::new(0.0, 0.0, 10.0, 30.0));
        cp.text(
            2.0,
            4.0,
            "Hello world",
            13.0,
            Weight::Regular,
            Rgba([1.0, 1.0, 1.0, 1.0]),
        );
        cp.pop_clip();
        let outside_cov = (0..60u32)
            .flat_map(|y| (20..160u32).map(move |x| (x, y)))
            .filter(|&(x, y)| px(&cp, x, y).3 > 0)
            .count();
        assert_eq!(outside_cov, 0, "text leaked past clip boundary");
    }

    #[test]
    fn icons_and_shadow_render() {
        let mut p = PngPainter::new(200.0, 40.0, 2.0);
        let white = Rgba([1.0, 1.0, 1.0, 1.0]);
        let icons = [
            Icon::Plus,
            Icon::Close,
            Icon::Split,
            Icon::Search,
            Icon::Bell,
            Icon::Gear,
            Icon::Dot,
            Icon::Chevron,
            Icon::Server,
            Icon::Terminal,
            Icon::Agent,
            Icon::Check,
            Icon::Warn,
        ];
        for (i, icon) in icons.iter().enumerate() {
            let x = 2.0 + i as f32 * 15.0;
            p.icon(Rect::new(x, 2.0, 14.0, 14.0), *icon, white);
            let x0 = (x * 2.0) as u32;
            let cov = (4..32u32)
                .flat_map(|y| (x0..x0 + 28).map(move |px_x| (px_x, y)))
                .filter(|&(px_x, y)| px(&p, px_x, y).3 > 0)
                .count();
            assert!(cov > 0, "icon {icon:?} produced no pixels");
        }

        let mut sp = PngPainter::new(80.0, 80.0, 2.0);
        sp.shadow(
            Rect::new(20.0, 20.0, 40.0, 40.0),
            8.0,
            16.0,
            Rgba([0.0, 0.0, 0.0, 0.5]),
        );
        // Just outside the rect edge (x=19 logical -> x=38 device), shadow alpha should be > 0.
        assert!(px(&sp, 38, 80).3 > 0, "expected shadow outside rect");
    }

    #[test]
    fn previews() {
        let Ok(dir) = std::env::var("LB_PNG_DIR") else {
            return;
        };
        let dir = PathBuf::from(dir);
        let input = Input::default();

        // 1. tabbar-night.png
        let st = fixture();
        render_chrome(1000.0, 120.0, &st, &input)
            .save(&dir.join("tabbar-night.png"))
            .unwrap();

        // 2. tabbar-day.png
        let mut st = fixture();
        st.theme = crate::theme::presets::day();
        render_chrome(1000.0, 120.0, &st, &input)
            .save(&dir.join("tabbar-day.png"))
            .unwrap();

        // 3. palette-night.png
        let mut st = fixture();
        st.overlays.palette = true;
        render_chrome(1000.0, 700.0, &st, &input)
            .save(&dir.join("palette-night.png"))
            .unwrap();

        // 4. picker-night.png
        let mut st = fixture();
        st.overlays.picker = true;
        render_chrome(1000.0, 700.0, &st, &input)
            .save(&dir.join("picker-night.png"))
            .unwrap();

        // 5. settings-night.png
        let mut st = fixture();
        st.overlays.settings = true;
        render_chrome(1000.0, 700.0, &st, &input)
            .save(&dir.join("settings-night.png"))
            .unwrap();

        // 6. sidebar-night.png
        let mut st = fixture();
        st.sidebar_open = true;
        render_chrome(1000.0, 700.0, &st, &input)
            .save(&dir.join("sidebar-night.png"))
            .unwrap();
    }

    /// v0.2.0 surfaces: tab overflow, palette recents, picker previews, settings options,
    /// config toast. Written only when LB_PNG_DIR is set.
    #[test]
    fn previews_v2() {
        let Ok(dir) = std::env::var("LB_PNG_DIR") else {
            return;
        };
        let dir = PathBuf::from(dir);
        let idle = Input::default();
        let key = |k: crate::ui::Key| Input {
            keys: vec![k],
            ..Default::default()
        };

        // Tab overflow: 30 tabs, the 26th active.
        let mut st = fixture();
        if let Some(sv) = st.servers.get_mut("local") {
            let s = &mut sv.sessions[0];
            for i in 0..27 {
                let mut t = s.tabs[1].clone();
                t.id = format!("tx{i}");
                t.title = format!("build {i}");
                s.tabs.push(t);
            }
            s.active_tab = Some("tx22".into());
        }
        if let Some(f) = &mut st.focus {
            f.tab = "tx22".into();
        }
        let mut ch = Chrome::default();
        render_with(&mut ch, 900.0, 120.0, &st, &idle);
        render_with(&mut ch, 900.0, 120.0, &st, &idle)
            .save(&dir.join("tabs-overflow.png"))
            .unwrap();

        // Palette with recents.
        let mut st = fixture();
        st.overlays.palette = true;
        let mut ch = Chrome::default();
        for _ in 0..3 {
            ch.finder.recents.record("split.below", st.now);
        }
        ch.finder.recents.record("tab.new", st.now);
        render_with(&mut ch, 1000.0, 700.0, &st, &idle);
        render_with(&mut ch, 1000.0, 700.0, &st, &idle)
            .save(&dir.join("palette-recents.png"))
            .unwrap();

        // Picker with previews: select the "claude" pane row.
        let mut st = fixture();
        st.overlays.picker = true;
        st.previews.insert(
            "local/p1".into(),
            vec![
                "Edited src/watch.rs (+212 -0)".into(),
                "Do you want to apply this edit?".into(),
                "> 1. Yes  2. No".into(),
            ],
        );
        let mut ch = Chrome::default();
        render_with(&mut ch, 1000.0, 700.0, &st, &idle);
        render_with(&mut ch, 1000.0, 700.0, &st, &key(crate::ui::Key::Down));
        render_with(&mut ch, 1000.0, 700.0, &st, &key(crate::ui::Key::Down));
        render_with(&mut ch, 1000.0, 700.0, &st, &idle)
            .save(&dir.join("picker-preview.png"))
            .unwrap();

        // Settings with options and appearance following; keyboard focus on a switch.
        let mut st = fixture();
        st.overlays.settings = true;
        if let Some(c) = &mut st.config {
            c.settings = serde_json::json!({
                "follow_system_appearance": true,
                "theme_light": "Ladybird Day",
                "theme_dark": "Ladybird Night",
                "font_ligatures": false,
                "status_bar": false,
            });
        }
        let mut ch = Chrome::default();
        render_with(&mut ch, 1000.0, 900.0, &st, &idle);
        for _ in 0..4 {
            render_with(&mut ch, 1000.0, 900.0, &st, &key(crate::ui::Key::Tab));
        }
        render_with(&mut ch, 1000.0, 900.0, &st, &idle)
            .save(&dir.join("settings-v2.png"))
            .unwrap();

        // Config error toast.
        let mut st = fixture();
        if let Some(c) = &mut st.config {
            c.settings = serde_json::json!({
                "config_error": "init.lua:12: attempt to call a nil value (field 'bnd')"
            });
        }
        render_chrome(1000.0, 400.0, &st, &idle)
            .save(&dir.join("toast-night.png"))
            .unwrap();
        st.theme = crate::theme::presets::day();
        render_chrome(1000.0, 400.0, &st, &idle)
            .save(&dir.join("toast-day.png"))
            .unwrap();

        // Settings: a remote whose certificate changed, and a wss:// URL being typed.
        let mut st = fixture();
        st.overlays.settings = true;
        let mut s = st.servers["local"].clone();
        s.id = "r9".into();
        s.name = "build-box".into();
        s.url = "wss://build:7711/ws".into();
        s.conn = crate::model::Conn::Offline(
            "TLS certificate of build:7711 does NOT match the pinned fingerprint. \
             If the change is expected run: lb known forget build:7711"
                .into(),
        );
        st.servers.insert("r9".into(), s);
        let mut ch = Chrome::default();
        render_with(&mut ch, 1000.0, 1000.0, &st, &idle);
        let url = crate::ui::Input {
            text: "wss://lab:7711/ws".into(),
            ..Default::default()
        };
        // Focus the URL field by keyboard: Tab through the 8 stops before it.
        for _ in 0..7 {
            render_with(&mut ch, 1000.0, 1000.0, &st, &key(crate::ui::Key::Tab));
        }
        render_with(&mut ch, 1000.0, 1000.0, &st, &url);
        render_with(&mut ch, 1000.0, 1000.0, &st, &idle)
            .save(&dir.join("settings-pin.png"))
            .unwrap();

        // Activity: an upload in flight.
        let mut st = fixture();
        st.overlays.activity = true;
        st.activity.insert(
            0,
            crate::model::ActivityItem {
                at: 9_990,
                server: "local".into(),
                pane: Some("upload".into()),
                title: "Upload dataset.parquet".into(),
                body: "to this Mac · 61.2 of 148.0 MiB (41%)".into(),
                status: None,
                read: false,
                progress: Some(0.41),
            },
        );
        render_chrome(1000.0, 500.0, &st, &idle)
            .save(&dir.join("activity-upload.png"))
            .unwrap();
    }
}
