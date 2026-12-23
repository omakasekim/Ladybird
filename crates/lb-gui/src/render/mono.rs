//! Cell layout of monospace UI text (`Weight::Mono`): which characters share a cell, how many
//! cells a cluster takes, and byte offset <-> column conversion. The painters, the recorder used
//! in tests and the review diff all go through this file, so a highlight drawn at a column always
//! sits under the glyph drawn there.
//!
//! The rules follow the terminal grid: combining marks, variation selectors, skin tones, ZWJ
//! sequences and flag pairs belong to the character before them, and a cluster takes one or two
//! cells.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// One grapheme-like cluster of a string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cluster<'a> {
    pub text: &'a str,
    /// Byte offset in the string.
    pub start: usize,
    /// 1 or 2.
    pub cells: usize,
}

pub struct Clusters<'a> {
    s: &'a str,
    pos: usize,
}

/// The clusters of `s`, in order.
pub fn clusters(s: &str) -> Clusters<'_> {
    Clusters { s, pos: 0 }
}

fn is_regional(c: char) -> bool {
    matches!(c, '\u{1F1E6}'..='\u{1F1FF}')
}

fn is_skin_tone(c: char) -> bool {
    matches!(c, '\u{1F3FB}'..='\u{1F3FF}')
}

/// Characters that never start a cell of their own.
fn attaches(c: char) -> bool {
    // Controls have no width either, but they are not marks.
    c >= '\u{300}' && c.width() == Some(0)
}

impl<'a> Iterator for Clusters<'a> {
    type Item = Cluster<'a>;

    fn next(&mut self) -> Option<Cluster<'a>> {
        let start = self.pos;
        let rest = self.s.get(start..)?;
        let b = rest.as_bytes();
        let first = *b.first()?;
        // ASCII followed by ASCII: no mark can follow.
        if first < 0x80 && b.get(1).is_none_or(|&n| n < 0x80) {
            self.pos += 1;
            return Some(Cluster {
                text: &rest[..1],
                start,
                cells: 1,
            });
        }
        let mut it = rest.char_indices();
        let (_, base) = it.next()?;
        let mut end = base.len_utf8();
        let mut prev = base;
        let mut paired = false;
        for (i, c) in it {
            let joins = attaches(c)
                || (prev == '\u{200D}' && c > '\u{A8}')
                || (is_skin_tone(c) && prev > '\u{7F}')
                || (is_regional(c) && is_regional(base) && !paired);
            if !joins {
                break;
            }
            paired |= is_regional(c);
            end = i + c.len_utf8();
            prev = c;
        }
        self.pos += end;
        let text = &rest[..end];
        Some(Cluster {
            text,
            start,
            cells: text.width().clamp(1, 2),
        })
    }
}

/// Cells `s` takes.
pub fn cells(s: &str) -> usize {
    if s.is_ascii() {
        return s.len();
    }
    clusters(s).map(|c| c.cells).sum()
}

/// Byte offset of the first cluster that ends after `col` cells (the string's length past its
/// end): the cut for a string scrolled by `col` columns. Also returns the column that cluster
/// starts at (one less than `col` when a wide character straddles it).
pub fn byte_at(s: &str, col: usize) -> (usize, usize) {
    if s.is_ascii() {
        let b = col.min(s.len());
        return (b, b);
    }
    let mut at = 0;
    for c in clusters(s) {
        if at + c.cells > col {
            return (c.start, at);
        }
        at += c.cells;
    }
    (s.len(), at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(s: &str) -> Vec<(&str, usize)> {
        clusters(s).map(|c| (c.text, c.cells)).collect()
    }

    #[test]
    fn ascii_and_wide() {
        assert_eq!(split("a b"), vec![("a", 1), (" ", 1), ("b", 1)]);
        assert_eq!(split("한a日"), vec![("한", 2), ("a", 1), ("日", 2)]);
        assert_eq!(cells("fn main() {"), 11);
        assert_eq!(cells("한a日"), 5);
        assert_eq!(cells(""), 0);
    }

    #[test]
    fn marks_and_emoji_sequences_share_a_cell() {
        assert_eq!(split("e\u{301}x"), vec![("e\u{301}", 1), ("x", 1)]);
        assert_eq!(split("👨\u{200d}👩\u{200d}👧!").len(), 2);
        assert_eq!(cells("👨\u{200d}👩\u{200d}👧"), 2);
        assert_eq!(split("👋🏽"), vec![("👋🏽", 2)]);
        // Two flags are two clusters, not one of four letters.
        assert_eq!(split("🇰🇷🇺🇸"), vec![("🇰🇷", 2), ("🇺🇸", 2)]);
        assert_eq!(split("1\u{fe0f}\u{20e3}").len(), 1);
        // Decomposed Hangul composes into one cluster.
        assert_eq!(
            split("\u{1112}\u{1161}\u{11ab}"),
            vec![("\u{1112}\u{1161}\u{11ab}", 2)]
        );
        // A mark with nothing before it still takes a cell.
        assert_eq!(cells("\u{301}"), 1);
    }

    #[test]
    fn columns_map_to_bytes() {
        assert_eq!(byte_at("hello", 2), (2, 2));
        assert_eq!(byte_at("hello", 9), (5, 5));
        // Column 1 is inside 한: the cut stays before it.
        assert_eq!(byte_at("한글", 1), (0, 0));
        assert_eq!(byte_at("한글", 2), (3, 2));
        assert_eq!(byte_at("한글", 7), (6, 4));
        for (s, n) in [("a한e\u{301}👋🏽z", 7usize)] {
            assert_eq!(cells(s), n);
            for col in 0..=n {
                assert!(s.is_char_boundary(byte_at(s, col).0));
            }
        }
    }
}
