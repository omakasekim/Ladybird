//! Colour resolution for renderers: theme colours + xterm 256 palette + program overrides.

use crate::{CellFlags, CellView, Color, Terminal};

/// Parse `#rrggbb` (or `rrggbb`).
pub fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let h = s.trim().trim_start_matches('#');
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

/// xterm's 256-colour table for indices 16..=255 (0..16 come from the theme).
pub fn xterm_256(i: u8) -> [u8; 3] {
    match i {
        16..=231 => {
            let i = i - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            [level(i / 36), level((i / 6) % 6), level(i % 6)]
        }
        232..=255 => {
            let v = 8 + (i - 232) * 10;
            [v, v, v]
        }
        _ => DEFAULT_ANSI[i as usize],
    }
}

const DEFAULT_ANSI: [[u8; 3]; 16] = [
    [0x1d, 0x1d, 0x20],
    [0xe5, 0x48, 0x4d],
    [0x4c, 0xc3, 0x8a],
    [0xe5, 0xb5, 0x4b],
    [0x5b, 0x9c, 0xf5],
    [0xc0, 0x7c, 0xe8],
    [0x4f, 0xc1, 0xc9],
    [0xc9, 0xc9, 0xcc],
    [0x5a, 0x5a, 0x60],
    [0xff, 0x6b, 0x6f],
    [0x6e, 0xdb, 0xa3],
    [0xf2, 0xcb, 0x6b],
    [0x80, 0xb4, 0xff],
    [0xd4, 0x9c, 0xf5],
    [0x75, 0xd9, 0xe0],
    [0xf2, 0xf2, 0xf4],
];

/// Resolved 256-colour palette plus default fg/bg/cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Palette {
    pub colors: [[u8; 3]; 256],
    pub fg: [u8; 3],
    pub bg: [u8; 3],
    pub cursor: [u8; 3],
    /// Draw bold text with the bright variant of ANSI colours 0..8 (off by default, as Ghostty).
    pub bold_is_bright: bool,
}

impl Default for Palette {
    fn default() -> Self {
        let mut colors = [[0u8; 3]; 256];
        for (i, c) in colors.iter_mut().enumerate() {
            *c = xterm_256(i as u8);
        }
        Palette {
            colors,
            fg: [0xe6, 0xe6, 0xe8],
            bg: [0x14, 0x14, 0x16],
            cursor: [0xe5, 0x48, 0x4d],
            bold_is_bright: false,
        }
    }
}

impl Palette {
    /// From an `lb_proto::Theme`. Bad hex values fall back to the defaults.
    pub fn from_theme(t: &lb_proto::Theme) -> Palette {
        let mut p = Palette::default();
        for (i, c) in t.ansi.iter().take(16).enumerate() {
            if let Some(rgb) = parse_hex(c) {
                p.colors[i] = rgb;
            }
        }
        p.fg = parse_hex(&t.foreground).unwrap_or(p.fg);
        p.bg = parse_hex(&t.background).unwrap_or(p.bg);
        p.cursor = parse_hex(&t.cursor).unwrap_or(p.cursor);
        p
    }

    /// Apply OSC 4/10/11/12 overrides the program set. Call when the terminal reports changes
    /// (cheap: 259 lookups).
    pub fn with_overrides(&self, term: &Terminal) -> Palette {
        let mut p = self.clone();
        for (i, slot) in p.colors.iter_mut().enumerate() {
            if let Some(c) = term.color_override(i) {
                *slot = c;
            }
        }
        if let Some(c) = term.color_override(256) {
            p.fg = c;
        }
        if let Some(c) = term.color_override(257) {
            p.bg = c;
        }
        if let Some(c) = term.color_override(258) {
            p.cursor = c;
        }
        p
    }

    #[inline]
    pub fn resolve(&self, c: Color, _is_fg: bool) -> [u8; 3] {
        match c {
            Color::Fg => self.fg,
            Color::Bg => self.bg,
            Color::Indexed(i) => self.colors[i as usize],
            Color::Rgb(r, g, b) => [r, g, b],
        }
    }

    /// Final (fg, bg) for a cell: bold-bright, dim, inverse and hidden applied.
    #[inline]
    pub fn cell_colors(&self, cell: &CellView) -> ([u8; 3], [u8; 3]) {
        let mut fgc = cell.fg;
        if self.bold_is_bright
            && cell.flags.contains(CellFlags::BOLD)
            && let Color::Indexed(i @ 0..=7) = fgc
        {
            fgc = Color::Indexed(i + 8);
        }
        let mut fg = self.resolve(fgc, true);
        let mut bg = self.resolve(cell.bg, false);
        if cell.flags.contains(CellFlags::DIM) {
            fg = mix(fg, bg, 0.66);
        }
        if cell.flags.contains(CellFlags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        if cell.flags.contains(CellFlags::HIDDEN) {
            fg = bg;
        }
        (fg, bg)
    }
}

/// `a * t + b * (1 - t)`.
#[inline]
pub fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let m = |x: u8, y: u8| {
        (f32::from(x) * t + f32::from(y) * (1.0 - t))
            .round()
            .clamp(0.0, 255.0) as u8
    };
    [m(a[0], b[0]), m(a[1], b[1]), m(a[2], b[2])]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cube_and_grey() {
        assert_eq!(xterm_256(16), [0, 0, 0]);
        assert_eq!(xterm_256(196), [255, 0, 0]);
        assert_eq!(xterm_256(231), [255, 255, 255]);
        assert_eq!(xterm_256(232), [8, 8, 8]);
        assert_eq!(xterm_256(255), [238, 238, 238]);
        assert_eq!(parse_hex("#E5484D"), Some([0xe5, 0x48, 0x4d]));
        assert_eq!(parse_hex("#e548"), None);
    }

    #[test]
    fn inverse_and_overrides() {
        let mut t = Terminal::new(10, 2, 0);
        t.feed(b"\x1b[7mX\x1b]11;rgb:01/02/03\x07");
        let p = Palette::default().with_overrides(&t);
        assert_eq!(p.bg, [1, 2, 3]);
        let cell = t.row(0).next().unwrap_or_else(|| unreachable!());
        let (fg, bg) = p.cell_colors(&cell);
        assert_eq!(fg, [1, 2, 3]);
        assert_eq!(bg, p.fg);
    }
}
