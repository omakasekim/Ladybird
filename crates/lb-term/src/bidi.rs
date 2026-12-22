//! Bidirectional text (owned by the bidi agent; docs/bidi.md).
//!
//! Follows the Terminal WG recommendation "BiDi in Terminal Emulators" (Egmont Koblinger) as far
//! as a cell grid allows:
//! - the grid, the cursor and the selection stay in logical order;
//! - in **implicit** mode (the default, `CSI 8 h`) each row is reordered for display only, with
//!   the Unicode Bidirectional Algorithm (UAX #9, `unicode-bidi`), and characters with the
//!   Bidi_Mirrored property are mirrored in right-to-left runs;
//! - in **explicit** mode (`CSI 8 l`) the application has already put the text in visual order
//!   and nothing is reordered;
//! - `CSI Ps SP k` (SCP) picks the paragraph direction: 0 default (left-to-right), 1 LTR, 2 RTL;
//! - DECSET 2501 autodetects the paragraph direction from the first strong character (falling
//!   back to the SCP direction), DECSET 2500 mirrors box-drawing characters in RTL runs.
//!
//! Each row is its own paragraph: soft-wrapped lines are not joined into one paragraph before
//! the algorithm runs, and the modes are terminal-wide rather than stored per paragraph.
//!
//! Rows without right-to-left characters (and an LTR paragraph direction) are never analysed:
//! [`row_needs_bidi`] is a scan of the base chars, so Latin output pays nothing else.

use alacritty_terminal::term::cell::{Cell, Flags};
use unicode_bidi::{BidiClass, BidiInfo, Level, bidi_class};

/// Bidi state set by the application (control sequences); see the module docs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BidiMode {
    /// BDSM reset (`CSI 8 l`): the application reorders, the terminal does not.
    pub explicit: bool,
    /// SCP (`CSI 2 SP k`): right-to-left paragraph direction.
    pub rtl: bool,
    /// DECSET 2501: paragraph direction from the first strong character.
    pub autodetect: bool,
    /// DECSET 2500: mirror box-drawing characters in right-to-left runs.
    pub box_mirror: bool,
}

/// Display order of one row: logical column <-> visual column. A wide character keeps its two
/// cells together: its first (logical) cell is at the lower visual column, the spacer next.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowLayout {
    vis_to_log: Vec<u16>,
    log_to_vis: Vec<u16>,
    /// Per logical column: the cell is in a right-to-left run (odd embedding level).
    rtl: Vec<bool>,
    /// The paragraph direction came out right-to-left.
    pub para_rtl: bool,
    box_mirror: bool,
}

impl RowLayout {
    /// Number of columns the layout covers.
    pub fn len(&self) -> usize {
        self.vis_to_log.len()
    }

    pub fn is_empty(&self) -> bool {
        self.vis_to_log.is_empty()
    }

    /// Visual column of logical column `col` (columns past the row map to themselves).
    #[inline]
    pub fn visual(&self, col: usize) -> usize {
        self.log_to_vis.get(col).map_or(col, |&v| v as usize)
    }

    /// Logical column drawn at visual column `vis`.
    #[inline]
    pub fn logical(&self, vis: usize) -> usize {
        self.vis_to_log.get(vis).map_or(vis, |&l| l as usize)
    }

    /// The logical cell `col` is in a right-to-left run.
    #[inline]
    pub fn is_rtl(&self, col: usize) -> bool {
        self.rtl.get(col).copied().unwrap_or(false)
    }

    /// The layout is the identity (nothing moves).
    pub fn is_identity(&self) -> bool {
        self.vis_to_log
            .iter()
            .enumerate()
            .all(|(i, &l)| i == l as usize)
    }

    /// The glyph to draw for `c` at logical `col`: its mirror image (`(` for `)`, and box
    /// drawing with DECSET 2500) in a right-to-left run, else `c`.
    pub fn display_char(&self, col: usize, c: char) -> char {
        if !self.is_rtl(col) {
            return c;
        }
        if let Some(m) = unicode_bidi_mirroring::get_mirrored(c) {
            return m;
        }
        if self.box_mirror
            && let Some(m) = box_mirrored(c)
        {
            return m;
        }
        c
    }
}

/// Characters that make a row worth analysing: strong right-to-left letters, Arabic digits
/// and the RTL formatting controls.
#[inline]
pub fn is_rtl_trigger(c: char) -> bool {
    let u = c as u32;
    if u < 0x0590 {
        return false;
    }
    matches!(u,
        0x0590..=0x08FF
        | 0xFB1D..=0xFDFF
        | 0xFE70..=0xFEFF
        | 0x10800..=0x10FFF
        | 0x1E800..=0x1EFFF
        | 0x200F | 0x202B | 0x202E | 0x2067)
}

/// Whether `cells` (one row) needs the bidi pass under `mode`. Cheap: one compare per cell
/// for Latin text, plus the zero-width list of cells that carry one.
#[inline]
pub fn row_needs_bidi(cells: &[Cell], mode: &BidiMode) -> bool {
    if mode.explicit {
        return false;
    }
    if mode.rtl {
        return true;
    }
    cells.iter().any(|cell| {
        is_rtl_trigger(cell.c)
            || cell
                .zerowidth()
                .is_some_and(|z| z.iter().any(|&c| is_rtl_trigger(c)))
    })
}

/// Reorder one row for display, or `None` when it displays in logical order (explicit mode, or
/// nothing in it moves).
pub fn layout_row(cells: &[Cell], mode: &BidiMode) -> Option<RowLayout> {
    if !row_needs_bidi(cells, mode) {
        return None;
    }
    let units = cells.iter().map(|c| {
        let spacer = c.flags.contains(Flags::WIDE_CHAR_SPACER);
        (c.c, spacer, c.zerowidth().unwrap_or(&[]))
    });
    let l = layout_units(units, mode);
    (!l.is_identity() || l.rtl.iter().any(|&r| r)).then_some(l)
}

/// Explicit formatting characters (embeddings, overrides, isolates, marks): kept in the text
/// the algorithm sees when they sit in a cell's zero-width list.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Core of [`layout_row`]: one `(base char, is a wide spacer, zero-width chars)` per column.
pub fn layout_units<'a>(
    cells: impl Iterator<Item = (char, bool, &'a [char])>,
    mode: &BidiMode,
) -> RowLayout {
    // Units: a cell, or a wide char with its spacer. `unit_of_byte` maps text offsets back.
    let mut text = String::new();
    let mut units: Vec<(u16, u8)> = Vec::new(); // (first logical column, cells)
    let mut base_byte: Vec<usize> = Vec::new(); // byte offset of each unit's base char
    let mut ncols = 0usize;
    for (col, (c, spacer, zw)) in cells.enumerate() {
        ncols = col + 1;
        if spacer
            && let Some(last) = units.last_mut()
            && last.0 as usize + last.1 as usize == col
        {
            last.1 += 1;
            continue;
        }
        let c = match c {
            '\0' | '\t' => ' ',
            c if bidi_class(c) == BidiClass::B => ' ',
            c => c,
        };
        units.push((col as u16, 1));
        base_byte.push(text.len());
        text.push(c);
        for &z in zw {
            if is_bidi_control(z) {
                text.push(z);
            }
        }
    }
    let para_rtl = if mode.autodetect {
        match unicode_bidi::get_base_direction(text.as_str()) {
            unicode_bidi::Direction::Rtl => true,
            unicode_bidi::Direction::Ltr => false,
            unicode_bidi::Direction::Mixed => mode.rtl,
        }
    } else {
        mode.rtl
    };
    let level = if para_rtl { Level::rtl() } else { Level::ltr() };
    let mut unit_levels: Vec<Level> = vec![level; units.len()];
    if !text.is_empty() {
        let info = BidiInfo::new(&text, Some(level));
        if let Some(para) = info.paragraphs.first() {
            let levels = info.reordered_levels(para, para.range.clone());
            for (u, &b) in base_byte.iter().enumerate() {
                if let Some(&l) = levels.get(b) {
                    unit_levels[u] = l;
                }
            }
        }
    }
    let order = BidiInfo::reorder_visual(&unit_levels);
    let mut vis_to_log = Vec::with_capacity(ncols);
    let mut rtl = vec![false; ncols];
    for &u in &order {
        let (start, n) = units[u];
        let odd = unit_levels[u].is_rtl();
        for k in 0..n as usize {
            let col = start as usize + k;
            vis_to_log.push(col as u16);
            rtl[col] = odd;
        }
    }
    let mut log_to_vis = vec![0u16; ncols];
    for (v, &l) in vis_to_log.iter().enumerate() {
        log_to_vis[l as usize] = v as u16;
    }
    RowLayout {
        vis_to_log,
        log_to_vis,
        rtl,
        para_rtl,
        box_mirror: mode.box_mirror,
    }
}

/// Left-right mirror image of a box-drawing or half-block character (DECSET 2500).
pub fn box_mirrored(c: char) -> Option<char> {
    const PAIRS: &[(u32, u32)] = &[
        (0x250C, 0x2510),
        (0x250D, 0x2511),
        (0x250E, 0x2512),
        (0x250F, 0x2513),
        (0x2514, 0x2518),
        (0x2515, 0x2519),
        (0x2516, 0x251A),
        (0x2517, 0x251B),
        (0x251C, 0x2524),
        (0x251D, 0x2525),
        (0x251E, 0x2526),
        (0x251F, 0x2527),
        (0x2520, 0x2528),
        (0x2521, 0x2529),
        (0x2522, 0x252A),
        (0x2523, 0x252B),
        (0x2552, 0x2555),
        (0x2553, 0x2556),
        (0x2554, 0x2557),
        (0x2558, 0x255B),
        (0x2559, 0x255C),
        (0x255A, 0x255D),
        (0x255E, 0x2561),
        (0x255F, 0x2562),
        (0x2560, 0x2563),
        (0x256D, 0x256E),
        (0x2570, 0x256F),
        (0x2571, 0x2572),
        (0x2574, 0x2576),
        (0x2578, 0x257A),
        (0x258C, 0x2590),
        (0x2596, 0x2597),
        (0x2598, 0x259D),
    ];
    let u = c as u32;
    PAIRS.iter().find_map(|&(a, b)| {
        if u == a {
            char::from_u32(b)
        } else if u == b {
            char::from_u32(a)
        } else {
            None
        }
    })
}
