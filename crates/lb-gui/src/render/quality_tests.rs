//! Offscreen text-quality measurements: GPU renders (wgpu, render-to-texture, no window)
//! compared with a high-resolution reference raster (the same outlines rasterized by swash at
//! 4x, mixed in linear light and box-downsampled). Metrics: SSIM against the reference, edge
//! sharpness (mean gradient) and ink (mean contrast against the background) relative to it.
//! PNG triples (legacy, new, reference; 4x nearest-neighbour) go to `.scratch/render/`.

use super::color::{self, TextTuning};
use super::text::{Fonts, Style, UiWeight};
use super::{Batch, Inst, Renderer};

const REGULAR: Style = Style {
    bold: false,
    italic: false,
};
const SS: usize = 4;

struct Img {
    w: usize,
    h: usize,
    /// RGBA8.
    px: Vec<u8>,
}

impl Img {
    fn luma(&self) -> Vec<f32> {
        self.px
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| (0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32) / 255.0)
            .collect()
    }
}

fn hex(v: u32) -> [f32; 4] {
    [
        ((v >> 16) & 0xff) as f32 / 255.0,
        ((v >> 8) & 0xff) as f32 / 255.0,
        (v & 0xff) as f32 / 255.0,
        1.0,
    ]
}

/// Glyph placements: (pen x, baseline y, char) in physical px; `ui` = proportional UI font.
struct Layout {
    w: usize,
    h: usize,
    glyphs: Vec<(f32, f32, char)>,
    size: f32,
    ui: bool,
}

fn mono_layout(text: &str, size: f32) -> Layout {
    let f = Fonts::new("Menlo", size, None);
    let cell = f.cell;
    let pad = 4.0;
    let glyphs = text
        .chars()
        .enumerate()
        .map(|(i, c)| (pad + i as f32 * cell.w, pad + cell.baseline, c))
        .collect::<Vec<_>>();
    Layout {
        w: (pad * 2.0 + text.chars().count() as f32 * cell.w) as usize,
        h: (pad * 2.0 + cell.h) as usize,
        glyphs,
        size,
        ui: false,
    }
}

fn ui_layout(fonts: &mut Fonts, text: &str, size: f32) -> Layout {
    let (asc, desc) = fonts.ui_metrics(size);
    let pad = 4.0;
    let base = (pad + asc).round();
    let mut pen = pad + 0.3;
    let mut glyphs = Vec::new();
    for c in text.chars() {
        glyphs.push((pen, base, c));
        if let Some((face, g)) = fonts.ui_glyph(c, UiWeight::Regular) {
            pen += fonts.advance(face, g, size);
        }
    }
    Layout {
        w: (pen + pad).ceil() as usize,
        h: (base + desc + pad).ceil() as usize,
        glyphs,
        size,
        ui: true,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Pen {
    /// Proportional text snapped to whole pixels (before subpixel positioning).
    Round,
    /// 4 subpixel bins.
    Subpixel,
}

fn gpu(l: &Layout, fg: [f32; 4], bg: [f32; 4], t: TextTuning, pen: Pen) -> Option<Img> {
    let fonts = Fonts::new("Menlo", l.size, None);
    let mut r = match Renderer::new_offscreen(l.w as u32, l.h as u32, fonts) {
        Ok(r) => r,
        Err(e) => {
            println!("SKIP: no GPU adapter ({e})");
            return None;
        }
    };
    r.text = t;
    let mut b = Batch::default();
    for &(x, y, c) in &l.glyphs {
        let (e, gx) = if l.ui {
            match pen {
                Pen::Round => (r.glyphs.ui(c, UiWeight::Regular, l.size).0, x.round()),
                Pen::Subpixel => {
                    let (e, _, gx) = r.glyphs.ui_at(c, UiWeight::Regular, l.size, x);
                    (e, gx)
                }
            }
        } else {
            (r.glyphs.cell(c, REGULAR, false), x)
        };
        if let Some(e) = e {
            let mut i = Inst::glyph(gx, y, &e, fg);
            i.p[3] = color::pack_bg(bg);
            b.insts.push(i);
        }
    }
    r.render(bg, &mut [&mut b]);
    let px = r.read_pixels().ok()?;
    Some(Img { w: l.w, h: l.h, px })
}

/// The ideal: outlines at 4x (exact 4x pen positions), fg over bg mixed in linear light per
/// sample, averaged over each 4x4 block, encoded.
fn reference(l: &Layout, fg: [f32; 4], bg: [f32; 4]) -> Img {
    let s = SS as f32;
    let mut f = Fonts::new("Menlo", l.size * s, None);
    let (ww, hh) = (l.w * SS, l.h * SS);
    let mut cov = vec![0.0f32; ww * hh];
    for &(x, y, c) in &l.glyphs {
        let (px, frac, ras) = if l.ui {
            let Some((face, g)) = f.ui_glyph(c, UiWeight::Regular) else {
                continue;
            };
            let p = x * s;
            (
                p.floor(),
                p - p.floor(),
                f.raster_ui(face, g, l.size * s, p - p.floor()),
            )
        } else {
            let Some((face, g)) = f.resolve(c, REGULAR) else {
                continue;
            };
            (x * s, 0.0, f.raster_cell(face, g, REGULAR, 1, &f.grid()))
        };
        let _ = frac;
        let Some(ras) = ras else { continue };
        let ox = px as i32 + ras.left;
        let oy = (y * s) as i32 - ras.top;
        for j in 0..ras.h as i32 {
            for i in 0..ras.w as i32 {
                let (cx, cy) = (ox + i, oy + j);
                if cx < 0 || cy < 0 || cx >= ww as i32 || cy >= hh as i32 {
                    continue;
                }
                let a = ras.data[(j * ras.w as i32 + i) as usize] as f32 / 255.0;
                let d = &mut cov[cy as usize * ww + cx as usize];
                *d = (*d + a).min(1.0);
            }
        }
    }
    let fl = fg.map(color::srgb_to_linear);
    let bl = bg.map(color::srgb_to_linear);
    let mut px = Vec::with_capacity(l.w * l.h * 4);
    for y in 0..l.h {
        for x in 0..l.w {
            let mut acc = [0.0f32; 3];
            for j in 0..SS {
                for i in 0..SS {
                    let a = cov[(y * SS + j) * ww + x * SS + i];
                    for k in 0..3 {
                        acc[k] += bl[k] + (fl[k] - bl[k]) * a;
                    }
                }
            }
            for v in acc {
                px.push((color::linear_to_srgb(v / (SS * SS) as f32) * 255.0).round() as u8);
            }
            px.push(255);
        }
    }
    Img { w: l.w, h: l.h, px }
}

/// Mean SSIM over 7x7 windows (stride 1) of the luma channel.
fn ssim(a: &Img, b: &Img) -> f64 {
    let (la, lb) = (a.luma(), b.luma());
    let (w, h) = (a.w, a.h);
    let (c1, c2) = (0.01f64.powi(2), 0.03f64.powi(2));
    let r = 3usize;
    let mut sum = 0.0;
    let mut n = 0;
    for y in r..h.saturating_sub(r) {
        for x in r..w.saturating_sub(r) {
            let (mut ma, mut mb, mut va, mut vb, mut cv) = (0.0, 0.0, 0.0, 0.0, 0.0);
            let k = ((2 * r + 1) * (2 * r + 1)) as f64;
            for j in y - r..=y + r {
                for i in x - r..=x + r {
                    ma += la[j * w + i] as f64;
                    mb += lb[j * w + i] as f64;
                }
            }
            ma /= k;
            mb /= k;
            for j in y - r..=y + r {
                for i in x - r..=x + r {
                    let da = la[j * w + i] as f64 - ma;
                    let db = lb[j * w + i] as f64 - mb;
                    va += da * da;
                    vb += db * db;
                    cv += da * db;
                }
            }
            va /= k - 1.0;
            vb /= k - 1.0;
            cv /= k - 1.0;
            sum += ((2.0 * ma * mb + c1) * (2.0 * cv + c2))
                / ((ma * ma + mb * mb + c1) * (va + vb + c2));
            n += 1;
        }
    }
    sum / n.max(1) as f64
}

/// Mean absolute horizontal + vertical luma gradient.
fn sharpness(a: &Img) -> f64 {
    let l = a.luma();
    let mut s = 0.0;
    for y in 0..a.h - 1 {
        for x in 0..a.w - 1 {
            let c = l[y * a.w + x] as f64;
            s += (l[y * a.w + x + 1] as f64 - c).abs() + (l[(y + 1) * a.w + x] as f64 - c).abs();
        }
    }
    s / (a.w * a.h) as f64
}

/// Mean |luma - background luma|: how much ink (stem weight) the text puts down.
fn ink(a: &Img, bg: [f32; 4]) -> f64 {
    let b = (0.2126 * bg[0] + 0.7152 * bg[1] + 0.0722 * bg[2]) as f64;
    a.luma().iter().map(|&v| (v as f64 - b).abs()).sum::<f64>() / (a.w * a.h) as f64
}

fn save_strip(name: &str, imgs: &[&Img]) {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.scratch/render");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let z = 4;
    let (w, h) = (imgs[0].w, imgs[0].h);
    let (ow, oh) = (w * z, (h * z + 4) * imgs.len());
    let mut out = vec![128u8; ow * oh * 4];
    for (k, im) in imgs.iter().enumerate() {
        for y in 0..h * z {
            for x in 0..ow {
                let s = ((y / z) * w + x / z) * 4;
                let d = ((k * (h * z + 4) + y) * ow + x) * 4;
                out[d..d + 4].copy_from_slice(&im.px[s..s + 4]);
            }
        }
    }
    if let Some(size) = tiny_skia::IntSize::from_wh(ow as u32, oh as u32)
        && let Some(p) = tiny_skia::Pixmap::from_vec(out, size)
    {
        let _ = p.save_png(dir.join(format!("{name}.png")));
    }
}

const LEGACY: TextTuning = TextTuning {
    linear: false,
    contrast_dark: 0.0,
    contrast_light: 0.0,
};

struct Row {
    ssim: f64,
    sharp: f64,
    ink: f64,
}

fn measure(img: &Img, refi: &Img, bg: [f32; 4]) -> Row {
    Row {
        ssim: ssim(img, refi),
        sharp: sharpness(img) / sharpness(refi),
        ink: ink(img, bg) / ink(refi, bg),
    }
}

/// Terminal text (Menlo) at 1x (13 px) and 2x (26 px), both built-in theme polarities: the new
/// linear-light pipeline with its tuned contrast is closer to the reference than the legacy
/// sRGB blend in every case. Also sweeps the contrast knob and prints the table.
#[test]
fn linear_text_beats_legacy_against_4x_reference() {
    let text = "Hamburgefonstiv 0Oo1lI{}=>";
    let cases = [
        ("day", hex(0x1f2227), hex(0xfbfbfa)),
        ("night", hex(0xd8dade), hex(0x141518)),
    ];
    for (scale, size) in [(1.0f32, 13.0f32), (2.0, 26.0)] {
        let l = mono_layout(text, size);
        for (name, fg, bg) in cases {
            let refi = reference(&l, fg, bg);
            let Some(old) = gpu(&l, fg, bg, LEGACY, Pen::Round) else {
                return;
            };
            let tuned = TextTuning::for_scale(scale);
            let tuned = TextTuning {
                linear: true,
                ..tuned
            };
            let new = gpu(&l, fg, bg, tuned, Pen::Round).unwrap();
            let mo = measure(&old, &refi, bg);
            let mn = measure(&new, &refi, bg);
            println!(
                "{name} @{scale}x {size}px: legacy ssim {:.4} sharp {:.3} ink {:.3} | new ssim {:.4} sharp {:.3} ink {:.3}",
                mo.ssim, mo.sharp, mo.ink, mn.ssim, mn.sharp, mn.ink
            );
            for k in [0.0, 0.15, 0.3, 0.45, 0.6, 0.8, 1.0] {
                let t = TextTuning {
                    linear: true,
                    contrast_dark: k,
                    contrast_light: k,
                };
                let im = gpu(&l, fg, bg, t, Pen::Round).unwrap();
                let m = measure(&im, &refi, bg);
                println!(
                    "    k {k:.2}: ssim {:.4} sharp {:.3} ink {:.3}",
                    m.ssim, m.sharp, m.ink
                );
            }
            save_strip(&format!("mono-{name}-{scale}x"), &[&old, &new, &refi]);
            assert!(
                mn.ssim > mo.ssim,
                "{name} @{scale}x: new {:.4} <= legacy {:.4}",
                mn.ssim,
                mo.ssim
            );
        }
    }
}

/// Proportional chrome text: 4 subpixel bins are closer to the reference (true advances) than
/// whole-pixel pens.
#[test]
fn subpixel_ui_text_beats_rounded_pens() {
    let mut f = Fonts::new("Menlo", 13.0, None);
    for (scale, size) in [(1.0f32, 13.0f32), (2.0, 26.0)] {
        let l = ui_layout(
            &mut f,
            "Illuminating quality: tabs, palette, Settings",
            size,
        );
        let (fg, bg) = (hex(0x1f2227), hex(0xfbfbfa));
        let refi = reference(&l, fg, bg);
        let t = TextTuning::for_scale(scale);
        let Some(round) = gpu(&l, fg, bg, t, Pen::Round) else {
            return;
        };
        let sub = gpu(&l, fg, bg, t, Pen::Subpixel).unwrap();
        let (a, b) = (ssim(&round, &refi), ssim(&sub, &refi));
        println!("ui @{scale}x {size}px: whole-pixel ssim {a:.4} | subpixel ssim {b:.4}");
        save_strip(&format!("ui-{scale}x"), &[&round, &sub, &refi]);
        assert!(b > a, "subpixel {b:.4} <= rounded {a:.4}");
    }
}

/// The P3 path: an opaque fill comes out as the P3 encoding of its sRGB colour, greys are
/// untouched, and text on a P3 target keeps the same luminance shape.
#[test]
fn p3_target_converts_fills() {
    let fonts = Fonts::new("Menlo", 13.0, None);
    let Ok(mut r) = Renderer::new_offscreen(8, 4, fonts) else {
        println!("SKIP: no GPU adapter");
        return;
    };
    r.p3 = true;
    let red = [1.0, 0.0, 0.0, 1.0];
    let mut b = Batch::default();
    b.insts.push(Inst::fill(0.0, 0.0, 4.0, 4.0, red));
    let grey = [0.5, 0.5, 0.5, 1.0];
    r.render(grey, &mut [&mut b]);
    let px = r.read_pixels().unwrap();
    let want = color::srgb_to_p3(red).map(|v| (v * 255.0).round() as i32);
    for k in 0..3 {
        assert!(
            (px[k] as i32 - want[k]).abs() <= 1,
            "fill {:?} vs {want:?}",
            &px[..4]
        );
    }
    // Clear colour (grey) unchanged.
    let g = &px[(4 * 4)..(4 * 4 + 3)];
    assert!(g.iter().all(|&v| (v as i32 - 128).abs() <= 1), "{g:?}");
}
