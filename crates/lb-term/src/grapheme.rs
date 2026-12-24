//! Grapheme clustering for emoji sequences (owned by the graphics agent).
//!
//! Keeps emoji ZWJ sequences, emoji modifier sequences, regional indicator pairs,
//! VS16 emoji presentation sequences, and tag sequences in a single grid cell
//! (base char plus zero-width characters in the cell's `zerowidth` list), matching
//! Ghostty/kitty/WezTerm.
//!
//! Which characters join a cluster is decided by [`crate::emoji::join_rule`] (shared with the
//! web client); this module applies it to alacritty's grid.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Term, TermMode};

use crate::Listener;
pub(crate) use crate::emoji::{is_emoji_modifier, is_regional_indicator, join_rule};

/// Cell flags that belong to a cluster cell itself rather than a spacer cell.
/// Take them off with `difference`: `!` also drops the bit of `rect::PROTECTED`, which bitflags does
/// not know.
const CLUSTER_CLEAR_FLAGS: Flags = Flags::WIDE_CHAR
    .union(Flags::WIDE_CHAR_SPACER)
    .union(Flags::LEADING_WIDE_CHAR_SPACER)
    .union(Flags::WRAPLINE);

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

/// What [`join`] did with a char.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Joined {
    /// Not part of the previous cluster: print it.
    No,
    /// Added to the previous cell's cluster.
    InPlace,
    /// Added, and the cluster (now wide) moved from the last column to the next line, which may
    /// have scrolled the screen.
    Wrapped,
    /// Added, but the cluster (now wide) no longer fits before the right margin: its cell was
    /// blanked, and the caller wraps and writes it there.
    Carried(Box<Cell>),
}

/// Columns the cursor's text is confined to, while there are margins (`margins.rs`).
#[derive(Clone, Copy)]
pub(crate) struct Bounds {
    /// The left margin: nothing joins across it.
    pub left: usize,
    /// The column after the last one.
    pub end: usize,
}

/// The second half of a wide cluster.
pub(crate) fn spacer_of(cluster: &Cell) -> Cell {
    let flags = cluster.flags.difference(CLUSTER_CLEAR_FLAGS) | Flags::WIDE_CHAR_SPACER;
    template_spacer(cluster, flags)
}

/// Widen a narrow cell at `(line, x)` to 2 columns, updating neighbouring wide-char spacers,
/// cursor position, wrap state and damage. Returns true when it wrapped to the next line.
fn widen(term: &mut Term<Listener>, line: Line, x: usize, end: usize) -> bool {
    let cols = term.columns();
    if cols < 2 {
        return false;
    }
    if x + 1 < end {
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
            let spacer_flags =
                wide_cell.flags.difference(CLUSTER_CLEAR_FLAGS) | Flags::WIDE_CHAR_SPACER;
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
        if x + 2 < end {
            cursor.point.column = Column(x + 2);
            cursor.input_needs_wrap = false;
        } else {
            cursor.point.column = Column(end - 1);
            cursor.input_needs_wrap = true;
        }
        damage_line_span(term, line, x, damage_right);
        return false;
    }

    // Narrow cell is in the last column: wrap it to the next line just like alacritty does for a
    // wide char that does not fit.
    if !term.mode().contains(TermMode::LINE_WRAP) {
        return false;
    }

    let cluster = {
        let row = &mut term.grid_mut()[line];
        let mut cell = row[Column(x)].clone();
        cell.flags
            .remove(Flags::WRAPLINE | Flags::LEADING_WIDE_CHAR_SPACER);
        cell.flags.insert(Flags::WIDE_CHAR);
        let leading_flags = cell.flags.difference(CLUSTER_CLEAR_FLAGS)
            | Flags::LEADING_WIDE_CHAR_SPACER
            | Flags::WRAPLINE;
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
        let spacer_flags = cluster.flags.difference(CLUSTER_CLEAR_FLAGS) | Flags::WIDE_CHAR_SPACER;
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
    true
}

/// Called before `Term::input(c)`: add `c` to the previous cell's cluster when it belongs there
/// (it must not be printed on its own then).
#[inline]
pub(crate) fn join(term: &mut Term<Listener>, c: char, bounds: Option<Bounds>) -> Joined {
    let Some(prev_col) = prev_cell_col(term) else {
        return Joined::No;
    };
    let end = match bounds {
        Some(b) => {
            let cursor = &term.grid().cursor;
            if cursor.point.column.0 == b.left && !cursor.input_needs_wrap {
                return Joined::No;
            }
            b.end
        }
        None => term.columns(),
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

    let Some(should_widen) = join_rule(base, is_wide, zw_empty, zw_last, c) else {
        return Joined::No;
    };

    term.grid_mut()[line][Column(prev_col)].push_zerowidth(c);
    if should_widen {
        if bounds.is_some() && prev_col + 1 >= end {
            if !term.mode().contains(TermMode::LINE_WRAP) {
                return Joined::InPlace;
            }
            let cell = &mut term.grid_mut()[line][Column(prev_col)];
            let blank = template_spacer(cell, cell.flags.difference(CLUSTER_CLEAR_FLAGS));
            let mut cluster = std::mem::replace(cell, blank);
            cluster.flags.remove(CLUSTER_CLEAR_FLAGS);
            cluster.flags.insert(Flags::WIDE_CHAR);
            return Joined::Carried(Box::new(cluster));
        }
        if widen(term, line, prev_col, end) {
            return Joined::Wrapped;
        }
    } else {
        damage_line_span(term, line, prev_col, prev_col);
    }
    Joined::InPlace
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
