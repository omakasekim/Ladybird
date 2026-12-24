//! Which rows can a pattern match in at all? Asked before the regex engine walks the grid cell by
//! cell, which takes several times longer than reading the rows as text.
//!
//! Often every match of a pattern starts with one of a few literal strings (`error|warn` with
//! `error` or `warn`, `E\d+` with `E0` to `E9`). A line without any of them has no match. The answer
//! errs on the side of "maybe": the engine then decides.

use alacritty_terminal::term::cell::{Cell, Flags};
use memchr::memmem::Finder;
use regex_syntax::ParserBuilder;
use regex_syntax::hir::Look;
use regex_syntax::hir::literal::{Extractor, Seq};

use crate::compact::Rows;

/// More strings than this are slower to look for than they are worth.
const MAX: usize = 8;

#[derive(Default)]
pub(crate) struct Needles {
    /// In ASCII lower case, looked for in text in ASCII lower case. Empty: any line can match.
    pub finders: Vec<Finder<'static>>,
    /// Every match is at the start of a line (`^error`). The engine gives up on all it was asked to
    /// search at the first line that starts with something else, so it gets one line at a time.
    pub line_start: bool,
    text: Vec<u8>,
}

/// Grid lines to search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Range {
    pub first: i32,
    pub last: i32,
    /// Some cells compare as another char than their own ([`composed_char`]).
    pub composed: bool,
}

/// The char a cell compares as: its own with the cell's marks composed.
#[inline]
pub(crate) fn composed_char(c: &Cell) -> char {
    if c.extra.is_none() {
        return c.c;
    }
    crate::compose::base_of(c.c, c.zerowidth().unwrap_or(&[]))
}

impl Needles {
    /// For the pattern given to `RegexSearch::new`, which makes a pattern without capitals case
    /// insensitive.
    pub fn new(pattern: &str) -> Needles {
        let parsed = ParserBuilder::new()
            .case_insensitive(!pattern.chars().any(char::is_uppercase))
            .build()
            .parse(pattern);
        let Ok(hir) = parsed else {
            return Needles::default();
        };
        Needles {
            finders: finders(&Extractor::new().extract(&hir)),
            line_start: hir.properties().look_set_prefix().contains(Look::Start),
            text: Vec::new(),
        }
    }

    /// Ranges of grid lines within `first..=last` that a match can lie in, in order. Rows the
    /// engine reads as one line stay together; with [`line_start`](Self::line_start) each range is
    /// one such line. `marks`: some cells may have marks to compose (`compose.rs`).
    pub fn candidates(
        &mut self,
        rows: &mut Rows<'_>,
        first: i32,
        last: i32,
        marks: bool,
    ) -> Vec<Range> {
        if self.finders.is_empty() && !self.line_start && !marks {
            return vec![Range {
                first,
                last,
                composed: false,
            }];
        }
        let mut out: Vec<Range> = Vec::new();
        let mut start = first;
        self.text.clear();
        let (mut odd, mut composed) = (false, false);
        for l in first..=last {
            let row = rows.row(l);
            let whole = if marks {
                let (whole, changed) = push_composed(row, &mut self.text);
                composed |= changed;
                whole
            } else {
                push_chars(row, &mut self.text)
            };
            odd |= self.finders.is_empty()
                || !whole
                // The blank a wide char left counts when what follows is not searched.
                || (l == last && crate::search::ends_in_a_spacer(row));
            let wraps = crate::snapshot::wraps(row);
            // The engine does not see a line break in front of a wide char.
            let joined = l < last
                && (wraps
                    || rows
                        .row(l + 1)
                        .first()
                        .is_some_and(|c| c.flags.contains(Flags::WIDE_CHAR)));
            if joined {
                continue;
            }
            if odd || self.found() {
                match out.last_mut() {
                    Some(o)
                        if o.last + 1 == start && !self.line_start && o.composed == composed =>
                    {
                        o.last = l;
                    }
                    _ => out.push(Range {
                        first: start,
                        last: l,
                        composed,
                    }),
                }
            }
            start = l + 1;
            self.text.clear();
            (odd, composed) = (false, false);
        }
        out
    }

    fn found(&mut self) -> bool {
        self.text.make_ascii_lowercase();
        self.finders.iter().any(|f| f.find(&self.text).is_some())
    }
}

/// For the strings every match starts with, if they are few and long enough to help.
fn finders(prefixes: &Seq) -> Vec<Finder<'static>> {
    let mut all: Vec<Vec<u8>> = prefixes
        .literals()
        .unwrap_or_default()
        .iter()
        .map(|l| l.as_bytes().to_ascii_lowercase())
        .collect();
    all.sort_unstable();
    all.dedup();
    // A string that starts with another one adds nothing.
    all.dedup_by(|b, a| b.starts_with(a));
    if all.len() > MAX || all.iter().any(|l| l.len() < 2) {
        return Vec::new();
    }
    all.iter().map(|l| Finder::new(l).into_owned()).collect()
}

/// [`push_chars`] with the marks of each cell composed; also whether that changed anything.
fn push_composed(row: &[Cell], out: &mut Vec<u8>) -> (bool, bool) {
    let mut start = 0;
    for (i, cell) in row.iter().enumerate() {
        if cell.extra.is_none() {
            continue;
        }
        let c = composed_char(cell);
        if c == cell.c {
            continue;
        }
        let before = &row[start..i];
        let wide = cell.flags.contains(Flags::WIDE_CHAR);
        if !push_chars(before, out)
            || before
                .last()
                .is_some_and(|c| c.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER))
            || cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            || row
                .get(i + 1)
                .is_some_and(|s| s.flags.contains(Flags::WIDE_CHAR_SPACER))
                != wide
        {
            return (false, true);
        }
        let mut b = [0; 4];
        out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
        start = i + 1 + usize::from(wide);
    }
    (push_chars(&row[start..], out), start > 0)
}

/// The chars of a row as the engine gets them: each cell's own char, without the spacers of wide
/// ones. False when the row has a wide char or a spacer without the other half: the engine then
/// skips cells that are something else.
fn push_chars(row: &[Cell], out: &mut Vec<u8>) -> bool {
    const WIDE: Flags = Flags::WIDE_CHAR
        .union(Flags::WIDE_CHAR_SPACER)
        .union(Flags::LEADING_WIDE_CHAR_SPACER);
    let mut i = 0;
    while i < row.len() {
        let n = row[i..]
            .iter()
            .take_while(|c| c.c.is_ascii() && !c.flags.intersects(WIDE))
            .count();
        out.extend(row[i..i + n].iter().map(|c| c.c as u8));
        i += n;
        let Some(c) = row.get(i) else {
            break;
        };
        match c.flags & WIDE {
            Flags::WIDE_CHAR
                if row
                    .get(i + 1)
                    .is_some_and(|s| s.flags & WIDE == Flags::WIDE_CHAR_SPACER) =>
            {
                i += 2;
            }
            Flags::LEADING_WIDE_CHAR_SPACER
                if i + 1 == row.len() && c.flags.contains(Flags::WRAPLINE) =>
            {
                break;
            }
            f if f.is_empty() => i += 1,
            _ => return false,
        }
        let mut b = [0; 4];
        out.extend_from_slice(c.c.encode_utf8(&mut b).as_bytes());
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(p: &str) -> Vec<String> {
        let text = |f: &Finder| String::from_utf8_lossy(f.needle()).into_owned();
        Needles::new(p).finders.iter().map(text).collect()
    }

    #[test]
    fn strings_a_match_starts_with() {
        assert_eq!(strings("Error"), ["error"]);
        assert_eq!(strings("Error|Warn"), ["error", "warn"]);
        assert_eq!(strings("^한글"), ["한글"]);
        // The engine takes `k` for the Kelvin sign too.
        assert_eq!(strings("ok"), ["ok", "o\u{212a}"]);
        for p in ["", "e", ".*x", "a?b?", "[a-z]+", "\\bab|", "(", "\\d+ms"] {
            assert!(strings(p).is_empty(), "{p}");
        }
    }

    #[test]
    fn patterns_tied_to_the_start_of_a_line() {
        for (p, tied) in [
            ("^a", true),
            ("^a|^b", true),
            ("^a|b", false),
            ("a^", false),
        ] {
            assert_eq!(Needles::new(p).line_start, tied, "{p}");
        }
    }
}
