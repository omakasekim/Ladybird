//! Grapheme clustering for emoji sequences (owned by the graphics agent).
//!
//! Keeps emoji ZWJ sequences, emoji modifier sequences, regional indicator pairs,
//! VS16 emoji presentation sequences, and tag sequences in a single grid cell
//! (base char plus zero-width characters in the cell's `zerowidth` list), matching
//! Ghostty/kitty/WezTerm.
//!
//! Property tables (`EXTENDED_PICTOGRAPHIC` and `EMOJI`) are derived from Unicode 16.0
//! `emoji-data.txt` (https://www.unicode.org/Public/16.0.0/ucd/emoji/emoji-data.txt).

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Term, TermMode};
use unicode_width::UnicodeWidthChar;

use crate::Listener;

const ZWJ: char = '\u{200D}';
const VS15: char = '\u{FE0E}';
const VS16: char = '\u{FE0F}';

/// Cell flags that belong to a cluster cell itself rather than a spacer cell.
const CLUSTER_CLEAR_FLAGS: Flags = Flags::WIDE_CHAR
    .union(Flags::WIDE_CHAR_SPACER)
    .union(Flags::LEADING_WIDE_CHAR_SPACER)
    .union(Flags::WRAPLINE);

/// Unicode 16.0 `Extended_Pictographic` ranges (sorted, merged, inclusive).
const EXTENDED_PICTOGRAPHIC: &[(u32, u32)] = &[
    (0x00A9, 0x00A9),
    (0x00AE, 0x00AE),
    (0x203C, 0x203C),
    (0x2049, 0x2049),
    (0x2122, 0x2122),
    (0x2139, 0x2139),
    (0x2194, 0x2199),
    (0x21A9, 0x21AA),
    (0x231A, 0x231B),
    (0x2328, 0x2328),
    (0x2388, 0x2388),
    (0x23CF, 0x23CF),
    (0x23E9, 0x23F3),
    (0x23F8, 0x23FA),
    (0x24C2, 0x24C2),
    (0x25AA, 0x25AB),
    (0x25B6, 0x25B6),
    (0x25C0, 0x25C0),
    (0x25FB, 0x25FE),
    (0x2600, 0x2605),
    (0x2607, 0x2612),
    (0x2614, 0x2685),
    (0x2690, 0x2705),
    (0x2708, 0x2712),
    (0x2714, 0x2714),
    (0x2716, 0x2716),
    (0x271D, 0x271D),
    (0x2721, 0x2721),
    (0x2728, 0x2728),
    (0x2733, 0x2734),
    (0x2744, 0x2744),
    (0x2747, 0x2747),
    (0x274C, 0x274C),
    (0x274E, 0x274E),
    (0x2753, 0x2755),
    (0x2757, 0x2757),
    (0x2763, 0x2767),
    (0x2795, 0x2797),
    (0x27A1, 0x27A1),
    (0x27B0, 0x27B0),
    (0x27BF, 0x27BF),
    (0x2934, 0x2935),
    (0x2B05, 0x2B07),
    (0x2B1B, 0x2B1C),
    (0x2B50, 0x2B50),
    (0x2B55, 0x2B55),
    (0x3030, 0x3030),
    (0x303D, 0x303D),
    (0x3297, 0x3297),
    (0x3299, 0x3299),
    (0x1F000, 0x1F0FF),
    (0x1F10D, 0x1F10F),
    (0x1F12F, 0x1F12F),
    (0x1F16C, 0x1F171),
    (0x1F17E, 0x1F17F),
    (0x1F18E, 0x1F18E),
    (0x1F191, 0x1F19A),
    (0x1F1AD, 0x1F1E5),
    (0x1F201, 0x1F20F),
    (0x1F21A, 0x1F21A),
    (0x1F22F, 0x1F22F),
    (0x1F232, 0x1F23A),
    (0x1F23C, 0x1F23F),
    (0x1F249, 0x1F3FA),
    (0x1F400, 0x1F53D),
    (0x1F546, 0x1F64F),
    (0x1F680, 0x1F6FF),
    (0x1F774, 0x1F77F),
    (0x1F7D5, 0x1F7FF),
    (0x1F80C, 0x1F80F),
    (0x1F848, 0x1F84F),
    (0x1F85A, 0x1F85F),
    (0x1F888, 0x1F88F),
    (0x1F8AE, 0x1F8FF),
    (0x1F90C, 0x1F93A),
    (0x1F93C, 0x1F945),
    (0x1F947, 0x1FAFF),
    (0x1FC00, 0x1FFFD),
];

/// Unicode 16.0 `Emoji` ranges (sorted, merged, inclusive).
const EMOJI: &[(u32, u32)] = &[
    (0x0023, 0x0023),
    (0x002A, 0x002A),
    (0x0030, 0x0039),
    (0x00A9, 0x00A9),
    (0x00AE, 0x00AE),
    (0x203C, 0x203C),
    (0x2049, 0x2049),
    (0x2122, 0x2122),
    (0x2139, 0x2139),
    (0x2194, 0x2199),
    (0x21A9, 0x21AA),
    (0x231A, 0x231B),
    (0x2328, 0x2328),
    (0x23CF, 0x23CF),
    (0x23E9, 0x23F3),
    (0x23F8, 0x23FA),
    (0x24C2, 0x24C2),
    (0x25AA, 0x25AB),
    (0x25B6, 0x25B6),
    (0x25C0, 0x25C0),
    (0x25FB, 0x25FE),
    (0x2600, 0x2604),
    (0x260E, 0x260E),
    (0x2611, 0x2611),
    (0x2614, 0x2615),
    (0x2618, 0x2618),
    (0x261D, 0x261D),
    (0x2620, 0x2620),
    (0x2622, 0x2623),
    (0x2626, 0x2626),
    (0x262A, 0x262A),
    (0x262E, 0x262F),
    (0x2638, 0x263A),
    (0x2640, 0x2640),
    (0x2642, 0x2642),
    (0x2648, 0x2653),
    (0x265F, 0x2660),
    (0x2663, 0x2663),
    (0x2665, 0x2666),
    (0x2668, 0x2668),
    (0x267B, 0x267B),
    (0x267E, 0x267F),
    (0x2692, 0x2697),
    (0x2699, 0x2699),
    (0x269B, 0x269C),
    (0x26A0, 0x26A1),
    (0x26A7, 0x26A7),
    (0x26AA, 0x26AB),
    (0x26B0, 0x26B1),
    (0x26BD, 0x26BE),
    (0x26C4, 0x26C5),
    (0x26C8, 0x26C8),
    (0x26CE, 0x26CF),
    (0x26D1, 0x26D1),
    (0x26D3, 0x26D4),
    (0x26E9, 0x26EA),
    (0x26F0, 0x26F5),
    (0x26F7, 0x26FA),
    (0x26FD, 0x26FD),
    (0x2702, 0x2702),
    (0x2705, 0x2705),
    (0x2708, 0x270D),
    (0x270F, 0x270F),
    (0x2712, 0x2712),
    (0x2714, 0x2714),
    (0x2716, 0x2716),
    (0x271D, 0x271D),
    (0x2721, 0x2721),
    (0x2728, 0x2728),
    (0x2733, 0x2734),
    (0x2744, 0x2744),
    (0x2747, 0x2747),
    (0x274C, 0x274C),
    (0x274E, 0x274E),
    (0x2753, 0x2755),
    (0x2757, 0x2757),
    (0x2763, 0x2764),
    (0x2795, 0x2797),
    (0x27A1, 0x27A1),
    (0x27B0, 0x27B0),
    (0x27BF, 0x27BF),
    (0x2934, 0x2935),
    (0x2B05, 0x2B07),
    (0x2B1B, 0x2B1C),
    (0x2B50, 0x2B50),
    (0x2B55, 0x2B55),
    (0x3030, 0x3030),
    (0x303D, 0x303D),
    (0x3297, 0x3297),
    (0x3299, 0x3299),
    (0x1F004, 0x1F004),
    (0x1F0CF, 0x1F0CF),
    (0x1F170, 0x1F171),
    (0x1F17E, 0x1F17F),
    (0x1F18E, 0x1F18E),
    (0x1F191, 0x1F19A),
    (0x1F1E6, 0x1F1FF),
    (0x1F201, 0x1F202),
    (0x1F21A, 0x1F21A),
    (0x1F22F, 0x1F22F),
    (0x1F232, 0x1F23A),
    (0x1F250, 0x1F251),
    (0x1F300, 0x1F321),
    (0x1F324, 0x1F393),
    (0x1F396, 0x1F397),
    (0x1F399, 0x1F39B),
    (0x1F39E, 0x1F3F0),
    (0x1F3F3, 0x1F3F5),
    (0x1F3F7, 0x1F4FD),
    (0x1F4FF, 0x1F53D),
    (0x1F549, 0x1F54E),
    (0x1F550, 0x1F567),
    (0x1F56F, 0x1F570),
    (0x1F573, 0x1F57A),
    (0x1F587, 0x1F587),
    (0x1F58A, 0x1F58D),
    (0x1F590, 0x1F590),
    (0x1F595, 0x1F596),
    (0x1F5A4, 0x1F5A5),
    (0x1F5A8, 0x1F5A8),
    (0x1F5B1, 0x1F5B2),
    (0x1F5BC, 0x1F5BC),
    (0x1F5C2, 0x1F5C4),
    (0x1F5D1, 0x1F5D3),
    (0x1F5DC, 0x1F5DE),
    (0x1F5E1, 0x1F5E1),
    (0x1F5E3, 0x1F5E3),
    (0x1F5E8, 0x1F5E8),
    (0x1F5EF, 0x1F5EF),
    (0x1F5F3, 0x1F5F3),
    (0x1F5FA, 0x1F64F),
    (0x1F680, 0x1F6C5),
    (0x1F6CB, 0x1F6D2),
    (0x1F6D5, 0x1F6D7),
    (0x1F6DC, 0x1F6E5),
    (0x1F6E9, 0x1F6E9),
    (0x1F6EB, 0x1F6EC),
    (0x1F6F0, 0x1F6F0),
    (0x1F6F3, 0x1F6FC),
    (0x1F7E0, 0x1F7EB),
    (0x1F7F0, 0x1F7F0),
    (0x1F90C, 0x1F93A),
    (0x1F93C, 0x1F945),
    (0x1F947, 0x1F9FF),
    (0x1FA70, 0x1FA7C),
    (0x1FA80, 0x1FA89),
    (0x1FA8F, 0x1FAC6),
    (0x1FACE, 0x1FADC),
    (0x1FADF, 0x1FAE9),
    (0x1FAF0, 0x1FAF8),
];

#[inline]
fn in_ranges(c: char, table: &[(u32, u32)]) -> bool {
    let u = c as u32;
    table
        .binary_search_by(|&(lo, hi)| {
            if u < lo {
                std::cmp::Ordering::Greater
            } else if u > hi {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

#[inline]
pub(crate) fn is_extended_pictographic(c: char) -> bool {
    in_ranges(c, EXTENDED_PICTOGRAPHIC)
}

#[inline]
pub(crate) fn is_emoji(c: char) -> bool {
    in_ranges(c, EMOJI)
}

#[inline]
pub(crate) fn is_emoji_modifier(c: char) -> bool {
    matches!(c, '\u{1F3FB}'..='\u{1F3FF}')
}

#[inline]
pub(crate) fn is_regional_indicator(c: char) -> bool {
    matches!(c, '\u{1F1E6}'..='\u{1F1FF}')
}

/// Column of the previous grapheme cluster's base cell on the cursor's line, or `None` if at
/// line start or if the cell left of the cursor is an orphan/leading spacer.
#[inline]
fn prev_cell_col(term: &Term<Listener>) -> Option<usize> {
    let grid = term.grid();
    let line = grid.cursor.point.line;
    let col = if grid.cursor.input_needs_wrap {
        grid.cursor.point.column.0
    } else {
        grid.cursor.point.column.0.checked_sub(1)?
    };
    let row = &grid[line];
    let flags = row[Column(col)].flags;
    if flags.contains(Flags::WIDE_CHAR_SPACER) {
        let base = col.checked_sub(1)?;
        if row[Column(base)].flags.contains(Flags::WIDE_CHAR) {
            Some(base)
        } else {
            None
        }
    } else if flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
        None
    } else {
        Some(col)
    }
}

/// Copy attributes/colours/underline-colour/hyperlink from `src` into a blank spacer cell
/// (without copying `zerowidth`).
fn template_spacer(src: &Cell, flags: Flags) -> Cell {
    let mut cell = Cell {
        c: ' ',
        fg: src.fg,
        bg: src.bg,
        flags,
        extra: None,
    };
    if src.extra.is_some() {
        if let Some(ul) = src.underline_color() {
            cell.set_underline_color(Some(ul));
        }
        if let Some(hl) = src.hyperlink() {
            cell.set_hyperlink(Some(hl));
        }
    }
    cell
}

/// Mark `left..=right` inclusive on viewport `line` as damaged using `Term`'s public handler API.
fn damage_line_span(term: &mut Term<Listener>, line: Line, left: usize, right: usize) {
    use alacritty_terminal::vte::ansi::Handler;
    let cols = term.columns();
    if cols == 0 || line.0 < 0 || line.0 as usize >= term.screen_lines() {
        return;
    }
    let left = left.min(cols - 1);
    let right = right.min(cols - 1);
    let saved_point = term.grid().cursor.point;
    let saved_wrap = term.grid().cursor.input_needs_wrap;
    {
        let cursor = &mut term.grid_mut().cursor;
        cursor.point.line = line;
        cursor.point.column = Column(left);
    }
    term.move_forward(right.saturating_sub(left));
    let cursor = &mut term.grid_mut().cursor;
    cursor.point = saved_point;
    cursor.input_needs_wrap = saved_wrap;
}

/// Widen a narrow cell at `(line, x)` to 2 columns, updating neighbouring wide-char spacers,
/// cursor position, wrap state and damage.
fn widen(term: &mut Term<Listener>, line: Line, x: usize) {
    let cols = term.columns();
    if cols < 2 {
        return;
    }
    if x + 1 < cols {
        let mut clear_prev_leading = false;
        let mut damage_right = x + 1;
        {
            let row = &mut term.grid_mut()[line];
            let target_flags = row[Column(x + 1)].flags;
            if target_flags.intersects(Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER) {
                if target_flags.contains(Flags::WIDE_CHAR) && x + 2 < cols {
                    row[Column(x + 2)].flags.remove(Flags::WIDE_CHAR_SPACER);
                    damage_right = x + 2;
                }
                if x == 0 {
                    clear_prev_leading = true;
                }
            }
            let mut wide_cell = row[Column(x)].clone();
            wide_cell.flags.insert(Flags::WIDE_CHAR);
            let spacer_flags = (wide_cell.flags & !CLUSTER_CLEAR_FLAGS) | Flags::WIDE_CHAR_SPACER;
            let spacer = template_spacer(&wide_cell, spacer_flags);
            row[Column(x)] = wide_cell;
            row[Column(x + 1)] = spacer;
        }
        if clear_prev_leading && line != term.topmost_line() {
            let prev_line = line - 1i32;
            let last = Column(cols - 1);
            term.grid_mut()[prev_line][last]
                .flags
                .remove(Flags::LEADING_WIDE_CHAR_SPACER);
            damage_line_span(term, prev_line, cols - 1, cols - 1);
        }
        let cursor = &mut term.grid_mut().cursor;
        if x + 2 < cols {
            cursor.point.column = Column(x + 2);
            cursor.input_needs_wrap = false;
        } else {
            cursor.point.column = Column(cols - 1);
            cursor.input_needs_wrap = true;
        }
        damage_line_span(term, line, x, damage_right);
        return;
    }

    // Narrow cell is in the last column: wrap it to the next line just like alacritty does for a
    // wide char that does not fit.
    if !term.mode().contains(TermMode::LINE_WRAP) {
        return;
    }

    let cluster = {
        let row = &mut term.grid_mut()[line];
        let mut cell = row[Column(x)].clone();
        cell.flags
            .remove(Flags::WRAPLINE | Flags::LEADING_WIDE_CHAR_SPACER);
        cell.flags.insert(Flags::WIDE_CHAR);
        let leading_flags =
            (cell.flags & !CLUSTER_CLEAR_FLAGS) | Flags::LEADING_WIDE_CHAR_SPACER | Flags::WRAPLINE;
        row[Column(x)] = template_spacer(&cell, leading_flags);
        cell
    };
    damage_line_span(term, line, x, x);

    // Move to the next line (honouring scroll region and scrolling when at the bottom).
    {
        use alacritty_terminal::vte::ansi::Handler;
        term.linefeed();
    }
    let new_line = term.grid().cursor.point.line;
    let mut damage_right = 1;
    {
        let row = &mut term.grid_mut()[new_line];
        if row[Column(1)].flags.contains(Flags::WIDE_CHAR) && cols > 2 {
            row[Column(2)].flags.remove(Flags::WIDE_CHAR_SPACER);
            damage_right = 2;
        }
        let spacer_flags = (cluster.flags & !CLUSTER_CLEAR_FLAGS) | Flags::WIDE_CHAR_SPACER;
        let spacer = template_spacer(&cluster, spacer_flags);
        row[Column(0)] = cluster;
        row[Column(1)] = spacer;
    }
    let cursor = &mut term.grid_mut().cursor;
    if cols > 2 {
        cursor.point.column = Column(2);
        cursor.input_needs_wrap = false;
    } else {
        cursor.point.column = Column(1);
        cursor.input_needs_wrap = true;
    }
    damage_line_span(term, new_line, 0, damage_right);
}

/// Called before `Term::input(c)`. Returns true when `c` joined the previous cell's cluster
/// (and so must not be printed on its own).
#[inline]
pub(crate) fn join(term: &mut Term<Listener>, c: char) -> bool {
    let Some(prev_col) = prev_cell_col(term) else {
        return false;
    };
    let line = term.grid().cursor.point.line;
    let (base, is_wide, zw_empty, zw_last) = {
        let cell = &term.grid()[line][Column(prev_col)];
        let zw = cell.zerowidth().unwrap_or(&[]);
        (
            cell.c,
            cell.flags.contains(Flags::WIDE_CHAR),
            zw.is_empty(),
            zw.last().copied(),
        )
    };

    let should_widen = if zw_last == Some(ZWJ) && is_extended_pictographic(c) {
        if !is_extended_pictographic(base) {
            return false;
        }
        !is_wide && c.width() == Some(2)
    } else if is_emoji_modifier(c) {
        let base_ok = is_extended_pictographic(base)
            && (zw_empty || zw_last == Some(VS16) || zw_last.is_some_and(is_extended_pictographic));
        if !base_ok {
            return false;
        }
        !is_wide && c.width() == Some(2)
    } else if is_regional_indicator(c) {
        if !(is_regional_indicator(base) && zw_empty) {
            return false;
        }
        !is_wide
    } else if c == VS16
        && !is_wide
        && ((is_emoji(base) && zw_empty)
            || (zw_last != Some(VS15) && zw_last.is_some_and(is_extended_pictographic)))
    {
        true
    } else {
        // Tag characters (U+E0020..=U+E007F), ZWJ, VS15, combining marks and keycap U+20E3
        // are zero-width and attached by alacritty as today.
        return false;
    };

    term.grid_mut()[line][Column(prev_col)].push_zerowidth(c);
    if should_widen {
        widen(term, line, prev_col);
    } else {
        damage_line_span(term, line, prev_col, prev_col);
    }
    true
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::index::{Column, Line};
    use alacritty_terminal::term::cell::Flags;
    use unicode_width::UnicodeWidthChar;

    use crate::Terminal;

    fn cell_info(t: &Terminal, row: usize, col: usize) -> (char, bool, bool, Vec<char>) {
        let c = &t.row_cells(row)[col];
        (
            c.c,
            c.flags.contains(Flags::WIDE_CHAR),
            c.flags.contains(Flags::WIDE_CHAR_SPACER),
            c.zerowidth().map(<[char]>::to_vec).unwrap_or_default(),
        )
    }

    fn cursor(t: &Terminal) -> (usize, usize, bool) {
        let c = &t.term().grid().cursor;
        (
            c.point.line.0 as usize,
            c.point.column.0,
            c.input_needs_wrap,
        )
    }

    #[test]
    fn unicode_width_assumptions() {
        // Regional indicators are width 1 in unicode-width 0.2.
        assert_eq!('\u{1F1F0}'.width(), Some(1));
        assert_eq!('\u{1F1F7}'.width(), Some(1));
        // Emoji modifiers are width 2.
        assert_eq!('\u{1F3FD}'.width(), Some(2));
        // VS16, ZWJ, keycap combiner and tag characters are width 0.
        assert_eq!('\u{FE0F}'.width(), Some(0));
        assert_eq!('\u{200D}'.width(), Some(0));
        assert_eq!('\u{20E3}'.width(), Some(0));
        for u in 0xE0020u32..=0xE007Fu32 {
            assert_eq!(char::from_u32(u).unwrap().width(), Some(0), "U+{u:04X}");
        }
        // Black flag base is width 2.
        assert_eq!('\u{1F3F4}'.width(), Some(2));
    }

    #[test]
    fn zwj_family_sequence() {
        let mut t = Terminal::new(20, 4, 0);
        t.feed("👨\u{200D}👩\u{200D}👧x".as_bytes());
        assert_eq!(
            cell_info(&t, 0, 0),
            ('👨', true, false, vec!['\u{200D}', '👩', '\u{200D}', '👧'])
        );
        assert_eq!(cell_info(&t, 0, 1), (' ', false, true, vec![]));
        assert_eq!(cell_info(&t, 0, 2), ('x', false, false, vec![]));
        assert_eq!(cursor(&t), (0, 3, false));
    }

    #[test]
    fn heart_vs16_widens_to_two_cells() {
        let mut t = Terminal::new(20, 4, 0);
        t.feed("❤\u{FE0F}x".as_bytes());
        assert_eq!(cell_info(&t, 0, 0), ('❤', true, false, vec!['\u{FE0F}']));
        assert_eq!(cell_info(&t, 0, 1), (' ', false, true, vec![]));
        assert_eq!(cell_info(&t, 0, 2), ('x', false, false, vec![]));
        assert_eq!(cursor(&t), (0, 3, false));
    }

    #[test]
    fn heart_text_presentation_stays_narrow() {
        let mut t = Terminal::new(20, 4, 0);
        t.feed("❤\u{FE0E}x".as_bytes());
        assert_eq!(cell_info(&t, 0, 0), ('❤', false, false, vec!['\u{FE0E}']));
        assert_eq!(cell_info(&t, 0, 1), ('x', false, false, vec![]));
        assert_eq!(cursor(&t), (0, 2, false));
    }

    #[test]
    fn plain_letter_vs16_stays_narrow() {
        let mut t = Terminal::new(20, 4, 0);
        t.feed("a\u{FE0F}x".as_bytes());
        assert_eq!(cell_info(&t, 0, 0), ('a', false, false, vec!['\u{FE0F}']));
        assert_eq!(cell_info(&t, 0, 1), ('x', false, false, vec![]));
        assert_eq!(cursor(&t), (0, 2, false));
    }

    #[test]
    fn keycap_sequence_two_cells() {
        let mut t = Terminal::new(20, 4, 0);
        t.feed("1\u{FE0F}\u{20E3}x".as_bytes());
        assert_eq!(
            cell_info(&t, 0, 0),
            ('1', true, false, vec!['\u{FE0F}', '\u{20E3}'])
        );
        assert_eq!(cell_info(&t, 0, 1), (' ', false, true, vec![]));
        assert_eq!(cell_info(&t, 0, 2), ('x', false, false, vec![]));
        assert_eq!(cursor(&t), (0, 3, false));
    }

    #[test]
    fn skin_tone_modifier_single_cell() {
        let mut t = Terminal::new(20, 4, 0);
        t.feed("👍🏽x".as_bytes());
        assert_eq!(cell_info(&t, 0, 0), ('👍', true, false, vec!['🏽']));
        assert_eq!(cell_info(&t, 0, 1), (' ', false, true, vec![]));
        assert_eq!(cell_info(&t, 0, 2), ('x', false, false, vec![]));
        assert_eq!(cursor(&t), (0, 3, false));
    }

    #[test]
    fn regional_indicator_flag_pair() {
        let mut t = Terminal::new(20, 4, 0);
        t.feed("🇰🇷🇺🇸x".as_bytes());
        assert_eq!(cell_info(&t, 0, 0), ('🇰', true, false, vec!['🇷']));
        assert_eq!(cell_info(&t, 0, 1), (' ', false, true, vec![]));
        assert_eq!(cell_info(&t, 0, 2), ('🇺', true, false, vec!['🇸']));
        assert_eq!(cell_info(&t, 0, 3), (' ', false, true, vec![]));
        assert_eq!(cell_info(&t, 0, 4), ('x', false, false, vec![]));
        assert_eq!(cursor(&t), (0, 5, false));
    }

    #[test]
    fn narrow_zwj_wide_heart_on_fire() {
        let mut t = Terminal::new(20, 4, 0);
        t.feed("❤\u{200D}🔥x".as_bytes());
        assert_eq!(
            cell_info(&t, 0, 0),
            ('❤', true, false, vec!['\u{200D}', '🔥'])
        );
        assert_eq!(cell_info(&t, 0, 1), (' ', false, true, vec![]));
        assert_eq!(cell_info(&t, 0, 2), ('x', false, false, vec![]));
        assert_eq!(cursor(&t), (0, 3, false));
    }

    #[test]
    fn subdivision_flag_tags() {
        let mut t = Terminal::new(20, 4, 0);
        let england = "🏴\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}";
        t.feed(format!("{england}x").as_bytes());
        assert_eq!(
            cell_info(&t, 0, 0),
            (
                '🏴',
                true,
                false,
                vec![
                    '\u{E0067}',
                    '\u{E0062}',
                    '\u{E0065}',
                    '\u{E006E}',
                    '\u{E0067}',
                    '\u{E007F}'
                ]
            )
        );
        assert_eq!(cell_info(&t, 0, 1), (' ', false, true, vec![]));
        assert_eq!(cell_info(&t, 0, 2), ('x', false, false, vec![]));
        assert_eq!(cursor(&t), (0, 3, false));
    }

    #[test]
    fn combining_mark_and_cjk_unchanged() {
        let mut t = Terminal::new(20, 4, 0);
        t.feed("e\u{0301}한글".as_bytes());
        assert_eq!(cell_info(&t, 0, 0), ('e', false, false, vec!['\u{0301}']));
        assert_eq!(cell_info(&t, 0, 1), ('한', true, false, vec![]));
        assert_eq!(cell_info(&t, 0, 2), (' ', false, true, vec![]));
        assert_eq!(cell_info(&t, 0, 3), ('글', true, false, vec![]));
        assert_eq!(cell_info(&t, 0, 4), (' ', false, true, vec![]));
        assert_eq!(cursor(&t), (0, 5, false));
    }

    #[test]
    fn does_not_join_across_hard_line_start() {
        let mut t = Terminal::new(20, 4, 0);
        t.feed("👨\u{200D}\r\n👩".as_bytes());
        assert_eq!(cell_info(&t, 0, 0), ('👨', true, false, vec!['\u{200D}']));
        assert_eq!(cell_info(&t, 1, 0), ('👩', true, false, vec![]));
        assert_eq!(cursor(&t), (1, 2, false));
    }

    #[test]
    fn widen_in_last_column_wraps_with_leading_spacer() {
        let mut t = Terminal::new(5, 4, 0);
        t.feed("abcd❤\u{FE0F}z".as_bytes());
        let last = &t.row_cells(0)[4];
        assert!(last.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER));
        assert!(last.flags.contains(Flags::WRAPLINE));
        assert_eq!(cell_info(&t, 1, 0), ('❤', true, false, vec!['\u{FE0F}']));
        assert_eq!(cell_info(&t, 1, 1), (' ', false, true, vec![]));
        assert_eq!(cell_info(&t, 1, 2), ('z', false, false, vec![]));
        assert_eq!(cursor(&t), (1, 3, false));
    }

    #[test]
    fn widen_at_penultimate_column_sets_pending_wrap() {
        let mut t = Terminal::new(5, 4, 0);
        t.feed("abc❤\u{FE0F}".as_bytes());
        assert_eq!(cell_info(&t, 0, 3), ('❤', true, false, vec!['\u{FE0F}']));
        assert_eq!(cell_info(&t, 0, 4), (' ', false, true, vec![]));
        assert_eq!(cursor(&t), (0, 4, true));
        // A following ZWJ sequence still joins onto the cluster ending at the last column.
        t.feed("\u{200D}🔥".as_bytes());
        assert_eq!(
            cell_info(&t, 0, 3),
            ('❤', true, false, vec!['\u{FE0F}', '\u{200D}', '🔥'])
        );
        assert_eq!(cursor(&t), (0, 4, true));
    }

    #[test]
    fn widen_in_last_column_scrolls_at_bottom() {
        let mut t = Terminal::new(4, 2, 5);
        t.feed("1234\r\nabc🇰🇷".as_bytes());
        // Row 0 of screen holds 'abc' + LEADING_WIDE_CHAR_SPACER | WRAPLINE.
        let last = &t.row_cells(0)[3];
        assert!(last.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER));
        assert!(last.flags.contains(Flags::WRAPLINE));
        assert_eq!(cell_info(&t, 1, 0), ('🇰', true, false, vec!['🇷']));
        assert_eq!(cell_info(&t, 1, 1), (' ', false, true, vec![]));
        assert_eq!(cursor(&t), (1, 2, false));
        assert_eq!(t.history_size(), 1);
    }

    #[test]
    fn widen_overwrites_existing_wide_char_half() {
        let mut t = Terminal::new(10, 4, 0);
        // Col 0: 'a', Col 1..2: '한' (wide + spacer), Col 3: 'b'.
        // Go back to col 0, print '❤' + VS16 -> widens into col 1, clearing spacer flag at col 2.
        t.feed("a한b\x1b[1G❤\u{FE0F}".as_bytes());
        assert_eq!(cell_info(&t, 0, 0), ('❤', true, false, vec!['\u{FE0F}']));
        assert_eq!(cell_info(&t, 0, 1), (' ', false, true, vec![]));
        assert!(!t.row_cells(0)[2].flags.contains(Flags::WIDE_CHAR_SPACER));
        assert_eq!(cell_info(&t, 0, 3), ('b', false, false, vec![]));
        assert_eq!(cursor(&t), (0, 2, false));
    }

    #[test]
    fn snapshot_round_trip_preserves_clusters() {
        let mut a = Terminal::new(12, 6, 10);
        let england = "🏴\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}";
        let input = format!(
            "👨\u{200D}👩\u{200D}👧 ❤\u{FE0F} 👍🏽\r\n🇰🇷 ❤\u{200D}🔥 1\u{FE0F}\u{20E3} {england}\r\ne\u{0301} 한글 0123456789❤\u{FE0F}z"
        );
        a.feed(input.as_bytes());
        let snap = a.snapshot();
        let mut b = Terminal::new(12, 6, 10);
        b.feed(&snap);
        let (ga, gb) = (a.term().grid(), b.term().grid());
        assert_eq!(ga.history_size(), gb.history_size());
        assert_eq!(ga.cursor.point, gb.cursor.point);
        assert_eq!(ga.cursor.input_needs_wrap, gb.cursor.input_needs_wrap);
        let top = -(ga.history_size() as i32);
        for line in top..ga.screen_lines() as i32 {
            for col in 0..ga.columns() {
                let ca = &ga[Line(line)][Column(col)];
                let cb = &gb[Line(line)][Column(col)];
                assert_eq!(ca.c, cb.c, "line {line} col {col} char");
                assert_eq!(ca.flags, cb.flags, "line {line} col {col} flags");
                assert_eq!(
                    ca.zerowidth(),
                    cb.zerowidth(),
                    "line {line} col {col} zerowidth"
                );
            }
        }
    }

    #[test]
    fn disabled_matches_alacritty_old_behaviour() {
        let mut t = Terminal::new(20, 4, 0);
        t.set_grapheme_clusters(false);
        t.feed("❤\u{FE0F}x".as_bytes());
        assert_eq!(cell_info(&t, 0, 0), ('❤', false, false, vec!['\u{FE0F}']));
        assert_eq!(cell_info(&t, 0, 1), ('x', false, false, vec![]));
        assert_eq!(cursor(&t), (0, 2, false));

        let mut t = Terminal::new(20, 4, 0);
        t.set_grapheme_clusters(false);
        t.feed("👨\u{200D}👩".as_bytes());
        assert_eq!(cell_info(&t, 0, 0), ('👨', true, false, vec!['\u{200D}']));
        assert_eq!(cell_info(&t, 0, 2), ('👩', true, false, vec![]));
        assert_eq!(cursor(&t), (0, 4, false));

        let mut t = Terminal::new(20, 4, 0);
        t.set_grapheme_clusters(false);
        t.feed("👍🏽".as_bytes());
        assert_eq!(cell_info(&t, 0, 0), ('👍', true, false, vec![]));
        assert_eq!(cell_info(&t, 0, 2), ('🏽', true, false, vec![]));
        assert_eq!(cursor(&t), (0, 4, false));
    }

    #[test]
    fn chunked_zwj_with_bmp_pictograph_joins() {
        let mut t = Terminal::new(20, 4, 0);
        // Split right after ZWJ so fast.rs must check grid state across chunks.
        t.feed("👩\u{200D}".as_bytes());
        t.feed("⚕\u{FE0F}x".as_bytes());
        assert_eq!(
            cell_info(&t, 0, 0),
            ('👩', true, false, vec!['\u{200D}', '⚕', '\u{FE0F}'])
        );
        assert_eq!(cell_info(&t, 0, 1), (' ', false, true, vec![]));
        assert_eq!(cell_info(&t, 0, 2), ('x', false, false, vec![]));
        assert_eq!(cursor(&t), (0, 3, false));
    }
}
