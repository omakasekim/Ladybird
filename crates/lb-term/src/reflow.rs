//! The cursor when the width changes.
//!
//! A row that gets too short for the wide character at its end gives it to the next row and keeps a blank
//! in its place. alacritty moves the cursor by the width alone, so after a line with Hangul it ends up in
//! the middle of the last syllable, or further left with every such blank, and what is written next goes
//! over it. Here the cell in front of the cursor is marked before the resize, and the cursor is put behind
//! it again.

use std::sync::Arc;

use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::{Cell, CellExtra, Flags};

/// No program can write this as a mark on a character: it is no character.
const SIGN: char = '\u{10ffff}';

pub(crate) struct Mark {
    /// What the marked cell had before.
    extra: Option<Arc<CellExtra>>,
    /// At the start of a line the cell under the cursor is the marked one.
    under: bool,
}

/// The cell in front of the cursor, if its line has one.
fn in_front(grid: &Grid<Cell>) -> Option<Point> {
    let mut at = grid.cursor.point;
    if grid.cursor.input_needs_wrap {
        return Some(at);
    }
    if at.column > Column(0) {
        at.column -= 1;
        return Some(at);
    }
    if at.line <= grid.topmost_line() {
        return None;
    }
    at = Point::new(at.line - 1, grid.last_column());
    let flags = grid[at].flags;
    if flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
        at.column -= 1;
    }
    flags.contains(Flags::WRAPLINE).then_some(at)
}

pub(crate) fn mark(grid: &mut Grid<Cell>) -> Mark {
    let before = in_front(grid);
    let at = before.unwrap_or(grid.cursor.point);
    let cell = &mut grid[at];
    let extra = cell.extra.clone();
    cell.push_zerowidth(SIGN);
    Mark {
        extra,
        under: before.is_none(),
    }
}

/// Takes the mark away and puts the cursor where it was in its line.
pub(crate) fn unmark(grid: &mut Grid<Cell>, mark: Mark) {
    let Some(mut at) = find(grid) else { return };
    grid[at].extra = mark.extra;
    if at.line < Line(0) {
        if !pull_down(grid, -at.line.0 as usize) {
            return;
        }
        at.line = Line(0);
    }
    if mark.under {
        grid.cursor.point = at;
        return;
    }
    let last = grid.last_column();
    let end = grid[at.line][last].flags;
    let blank = at.column + 1 == last && end.contains(Flags::LEADING_WIDE_CHAR_SPACER);
    let at_the_end = at.column == last || blank;
    let goes_on = end.contains(Flags::WRAPLINE) && at.line < grid.bottommost_line();
    let cursor = &mut grid.cursor;
    cursor.input_needs_wrap = at_the_end && !goes_on;
    cursor.point = if at_the_end && goes_on {
        Point::new(at.line + 1, Column(0))
    } else {
        Point::new(at.line, (at.column + 1).min(last))
    };
}

/// Brings the last `rows` rows of the history back onto the screen, if there are as many empty ones at its
/// end. A cursor in the first row does not go with its text when that is joined to the row above:
/// alacritty leaves it in an empty row of its own.
fn pull_down(grid: &mut Grid<Cell>, rows: usize) -> bool {
    let (lines, columns) = (grid.screen_lines(), grid.columns());
    let clear = |grid: &Grid<Cell>, line: Line| {
        let mut cells = grid[line][..].iter();
        cells.all(|c| c.c == ' ' && c.zerowidth().is_none())
    };
    if rows >= lines || !(lines - rows..lines).all(|l| clear(grid, Line(l as i32))) {
        return false;
    }
    grid.cursor.point.line = Line(0);
    grid.resize(true, lines + rows, columns);
    grid.cursor.point.line = Line(0);
    grid.resize(true, lines, columns);
    // The empty row is not a part of the line.
    if clear(grid, Line(1)) {
        let last = grid.last_column();
        grid[Line(0)][last].flags.remove(Flags::WRAPLINE);
    }
    true
}

/// The marked cell: near the cursor, below or above it.
fn find(grid: &Grid<Cell>) -> Option<Point> {
    let near = grid.cursor.point.line.0;
    let below = near..=grid.bottommost_line().0;
    let above = (grid.topmost_line().0..near).rev();
    below.chain(above).find_map(|line| {
        let row = &grid[Line(line)];
        let marked = |c: &usize| {
            let marks = row[Column(*c)].zerowidth();
            marks.is_some_and(|m| m.contains(&SIGN))
        };
        let column = (0..grid.columns()).find(marked)?;
        Some(Point::new(Line(line), Column(column)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Terminal;

    /// A small generator, so that every run tries the same.
    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, n: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) as usize % n
        }
    }

    #[test]
    fn the_last_syllable_survives_a_narrower_pane() {
        let mut t = Terminal::new(20, 4, 100);
        t.feed("xxxxxx하나하나".as_bytes());
        t.resize(13, 4);
        assert_eq!(t.cursor().col, 2);
        t.feed("ab".as_bytes());
        assert_eq!(t.text(true, None), "xxxxxx하나하나ab");
        t.resize(20, 4);
        t.feed("다".as_bytes());
        assert_eq!(t.text(true, None), "xxxxxx하나하나ab다");
    }

    #[test]
    fn text_goes_on_where_it_was() {
        let words = [
            "a",
            "하",
            "ls -la ",
            "한글 입력",
            "漢字",
            "é",
            "각",
            "0123456789",
        ];
        let mut dice = Dice(7);
        for round in 0..400 {
            let mut t = Terminal::new(8 + dice.roll(40) as u16, 5, 1000);
            let mut want = String::new();
            for _ in 0..12 {
                let w = words[dice.roll(words.len())];
                t.feed(w.as_bytes());
                want.push_str(w);
                match dice.roll(6) {
                    0 => t.resize(8 + dice.roll(40) as u16, 5),
                    1 => t.resize(8 + dice.roll(40) as u16, 2 + dice.roll(8) as u16),
                    2 => {
                        t.feed(b"\x1b[?1049h");
                        t.feed("다른 화면".as_bytes());
                        t.resize(8 + dice.roll(40) as u16, 5);
                        t.feed(b"\x1b[?1049l");
                    }
                    3 if !want.ends_with('\n') => {
                        t.feed(b"\r\n");
                        want.push('\n');
                    }
                    _ => {}
                }
            }
            let got = t.text(true, None);
            let trim = |s: &str| -> Vec<String> {
                s.trim_end()
                    .split('\n')
                    .map(|l| l.trim_end().to_owned())
                    .collect()
            };
            assert_eq!(trim(&got), trim(&want), "round {round}");
        }
    }

    /// The rows above the cursor that belong to its line.
    fn rows_above(t: &Terminal) -> usize {
        let grid = t.term.grid();
        let mut line = grid.cursor.point.line;
        while line > grid.topmost_line() {
            let above: Line = line - 1;
            let last: &Cell = &grid[above][grid.last_column()];
            if !last.flags.contains(Flags::WRAPLINE) {
                break;
            }
            line = above;
        }
        (grid.cursor.point.line.0 - line.0) as usize
    }

    /// The characters of its line in front of the cursor.
    fn characters(t: &Terminal) -> usize {
        let grid = t.term.grid();
        let at = grid.cursor.point;
        let spacer = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
        let count = |line: Line, to: usize| {
            let cells = grid[line][..Column(to)].iter();
            cells.filter(|c| !c.flags.intersects(spacer)).count()
        };
        let above = (1..=rows_above(t)).map(|n| count(at.line - n as i32, grid.columns()));
        let here = at.column.0 + usize::from(grid.cursor.input_needs_wrap);
        above.sum::<usize>() + count(at.line, here)
    }

    /// The blank in front of a syllable that went to the next row is no part of the text, however often
    /// the line is written.
    #[test]
    fn a_line_that_is_written_again_has_no_blanks() {
        let text = "ab한글cd입력e하나둘셋";
        for cols in 5..34 {
            for row in [1, 6] {
                let mut t = Terminal::new(cols, 6, 100);
                t.feed(format!("\x1b[{row};1H{text}").as_bytes());
                for _ in 0..2 {
                    let up = "\x1bM".repeat(rows_above(&t));
                    t.feed(format!("\r{up}{text}").as_bytes());
                    let got = t.text(true, None);
                    assert_eq!(got.trim_start(), text, "{cols} columns, row {row}");
                }
            }
        }
    }

    /// In a line that is being edited the cursor stays on its character.
    #[test]
    fn the_cursor_stays_on_its_character() {
        let line: Vec<char> = "ab한글cd입력e하나둘셋".chars().collect();
        let text: String = line.iter().collect();
        for i in 0..=line.len() {
            let start: String = line[..i].iter().collect();
            for from in 9..34 {
                for to in 9..34 {
                    let mut t = Terminal::new(from, 6, 100);
                    t.feed(text.as_bytes());
                    // Written again up to there, as a shell does it.
                    let up = "\x1bM".repeat(rows_above(&t));
                    t.feed(format!("\r{up}{start}").as_bytes());
                    assert_eq!(characters(&t), i, "{from} columns");
                    // Not `text`: writing up to the end of a row cuts the line there.
                    let before = t.text(true, None);
                    t.resize(to, 6);
                    assert_eq!(characters(&t), i, "{from} to {to} columns");
                    assert_eq!(t.text(true, None), before, "{from} to {to} columns, {i}");
                }
            }
        }
    }
}
