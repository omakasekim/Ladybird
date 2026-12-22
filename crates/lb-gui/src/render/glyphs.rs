//! Glyph cache: rasterize once, pack into the alpha or colour atlas, hand out texel rects.

use std::collections::HashMap;

use super::atlas::{Alloc, Packer, Slot};
use super::boxdraw;
use super::text::{Fonts, Raster, Style, UiWeight};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphEntry {
    /// Texel rect x, y, w, h.
    pub uv: [f32; 4],
    /// Offset from the pen position: x right, y up from the baseline.
    pub left: f32,
    pub top: f32,
    pub color: bool,
}

pub struct Upload {
    pub color: bool,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

pub struct GlyphCache {
    pub fonts: Fonts,
    mask: Packer,
    color: Packer,
    cells: HashMap<(char, Style, bool), Option<GlyphEntry>>,
    ui: HashMap<(u32, u16, u32), Option<GlyphEntry>>,
    uploads: Vec<Upload>,
    mask_grow: Option<u32>,
    color_grow: Option<u32>,
    /// Bumped when the atlases were cleared: every cached GlyphEntry held elsewhere is stale.
    pub generation: u64,
}

impl GlyphCache {
    pub fn new(fonts: Fonts, mask: u32, mask_max: u32, color: u32, color_max: u32) -> GlyphCache {
        GlyphCache {
            fonts,
            mask: Packer::new(mask, mask_max),
            color: Packer::new(color, color_max),
            cells: HashMap::new(),
            ui: HashMap::new(),
            uploads: Vec::new(),
            mask_grow: None,
            color_grow: None,
            generation: 0,
        }
    }

    pub fn mask_size(&self) -> u32 {
        self.mask.size()
    }
    pub fn color_size(&self) -> u32 {
        self.color.size()
    }
    pub fn take_mask_grow(&mut self) -> Option<u32> {
        self.mask_grow.take()
    }
    pub fn take_color_grow(&mut self) -> Option<u32> {
        self.color_grow.take()
    }
    pub fn take_uploads(&mut self) -> Vec<Upload> {
        std::mem::take(&mut self.uploads)
    }

    /// Drop every cached glyph (font change, or the atlas is full).
    pub fn clear(&mut self) {
        self.cells.clear();
        self.ui.clear();
        self.mask.clear();
        self.color.clear();
        self.uploads.clear();
        self.generation += 1;
    }

    fn place(&mut self, r: Raster) -> Option<GlyphEntry> {
        if r.w == 0 || r.h == 0 {
            return None;
        }
        let packer = if r.color {
            &mut self.color
        } else {
            &mut self.mask
        };
        let slot: Slot = loop {
            match packer.alloc(r.w, r.h) {
                Alloc::Ok(s) => break s,
                Alloc::Grow(n) => {
                    packer.grow(n);
                    if r.color {
                        self.color_grow = Some(n);
                    } else {
                        self.mask_grow = Some(n);
                    }
                }
                Alloc::Full => {
                    // Start over; callers notice the generation bump and rebuild.
                    self.clear();
                    let packer = if r.color {
                        &mut self.color
                    } else {
                        &mut self.mask
                    };
                    match packer.alloc(r.w, r.h) {
                        Alloc::Ok(s) => break s,
                        _ => return None,
                    }
                }
            }
        };
        let e = GlyphEntry {
            uv: [slot.x as f32, slot.y as f32, r.w as f32, r.h as f32],
            left: r.left as f32,
            top: r.top as f32,
            color: r.color,
        };
        self.uploads.push(Upload {
            color: r.color,
            x: slot.x,
            y: slot.y,
            w: r.w,
            h: r.h,
            data: r.data,
        });
        Some(e)
    }

    /// Glyph for one terminal cell character. `wide` = occupies two cells.
    pub fn cell(&mut self, c: char, style: Style, wide: bool) -> Option<GlyphEntry> {
        if let Some(e) = self.cells.get(&(c, style, wide)) {
            return *e;
        }
        let cm = self.fonts.cell;
        let e = if boxdraw::handles(c) {
            let w = cm.w as u32 * if wide { 2 } else { 1 };
            let h = cm.h as u32;
            boxdraw::rasterize(c, w, h, self.fonts.line_px()).and_then(|data| {
                // Box glyphs fill the cell exactly: top-left at the cell origin.
                self.place(Raster {
                    left: 0,
                    top: cm.baseline as i32,
                    w,
                    h,
                    color: false,
                    data,
                })
            })
        } else {
            match self.fonts.resolve(c, style) {
                Some((face, g)) => {
                    let r = self
                        .fonts
                        .raster_cell(face, g, style, if wide { 2 } else { 1 });
                    r.and_then(|r| self.place(r))
                }
                None => None,
            }
        };
        self.cells.insert((c, style, wide), e);
        e
    }

    /// UI glyph for `c` at `size` physical px. Returns (entry, advance).
    pub fn ui(&mut self, c: char, weight: UiWeight, size: f32) -> (Option<GlyphEntry>, f32) {
        let Some((face, g)) = self.fonts.ui_glyph(c, weight) else {
            return (None, size * 0.5);
        };
        let adv = self.fonts.advance(face, g, size);
        let key = (face as u32, g, (size * 4.0).round() as u32);
        if let Some(e) = self.ui.get(&key) {
            return (*e, adv);
        }
        let e = self
            .fonts
            .raster_ui(face, g, size, 0.0)
            .and_then(|r| self.place(r));
        self.ui.insert(key, e);
        (e, adv)
    }

    pub fn ui_advance(&mut self, c: char, weight: UiWeight, size: f32) -> f32 {
        match self.fonts.ui_glyph(c, weight) {
            Some((face, g)) => self.fonts.advance(face, g, size),
            None => size * 0.5,
        }
    }
}
