//! Cached text measurement and single-line fitting (ellipsis). Shaping is the expensive part of
//! chrome drawing, so every width is measured once and reused across frames.

use crate::ui::{Painter, Rgba, Weight};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hash, Hasher};

/// FNV-1a: tiny, fast, good enough for short UI strings.
#[derive(Default)]
pub struct Fnv(u64);
impl Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        let mut h = if self.0 == 0 {
            0xcbf2_9ce4_8422_2325
        } else {
            self.0
        };
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        self.0 = h;
    }
}
type FnvBuild = BuildHasherDefault<Fnv>;

const CAP: usize = 8192;
const ELLIPSIS: &str = "…";

#[derive(Default)]
pub struct Measurer {
    cache: HashMap<u64, (f32, f32), FnvBuild>,
    scratch: String,
    /// The caret of the text field that has the keyboard, on this frame (logical px): the
    /// input method puts its candidates there.
    pub caret: Option<crate::ui::Rect>,
    pub hits: u64,
    pub misses: u64,
}

fn key(text: &str, size: f32, weight: Weight) -> u64 {
    let mut h = Fnv::default();
    text.hash(&mut h);
    size.to_bits().hash(&mut h);
    (weight as u8).hash(&mut h);
    h.finish()
}

impl Measurer {
    pub fn measure(
        &mut self,
        p: &mut dyn Painter,
        text: &str,
        size: f32,
        weight: Weight,
    ) -> (f32, f32) {
        let k = key(text, size, weight);
        if let Some(v) = self.cache.get(&k) {
            self.hits += 1;
            return *v;
        }
        self.misses += 1;
        if self.cache.len() >= CAP {
            self.cache.clear();
        }
        let v = p.measure(text, size, weight);
        self.cache.insert(k, v);
        v
    }

    pub fn width(&mut self, p: &mut dyn Painter, text: &str, size: f32, weight: Weight) -> f32 {
        self.measure(p, text, size, weight).0
    }

    /// Line height for a size (measured once).
    pub fn line_h(&mut self, p: &mut dyn Painter, size: f32, weight: Weight) -> f32 {
        let h = self.measure(p, "Ag", size, weight).1;
        if h > 0.0 { h } else { size * 1.3 }
    }

    /// Clears the cache (font or scale change).
    pub fn clear(&mut self) {
        self.cache.clear();
    }

    /// Byte length of the longest prefix of `text` that fits in `max_w` with an ellipsis,
    /// or `None` if the whole text fits.
    pub fn fit_len(
        &mut self,
        p: &mut dyn Painter,
        text: &str,
        size: f32,
        weight: Weight,
        max_w: f32,
    ) -> Option<usize> {
        if self.width(p, text, size, weight) <= max_w {
            return None;
        }
        // Binary search over char boundaries.
        let bounds_len = text.char_indices().count();
        let (mut lo, mut hi) = (0usize, bounds_len);
        let byte_at = |n: usize| text.char_indices().nth(n).map_or(text.len(), |(b, _)| b);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let b = byte_at(mid);
            self.scratch.clear();
            self.scratch.push_str(text[..b].trim_end());
            self.scratch.push_str(ELLIPSIS);
            let s = std::mem::take(&mut self.scratch);
            let w = self.width(p, &s, size, weight);
            self.scratch = s;
            if w <= max_w {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        Some(byte_at(lo))
    }

    /// Word-wraps `text` into at most `max_lines` byte ranges no wider than `max_w`; the last
    /// one holds the rest (draw it with [`draw_fit`](Self::draw_fit)). A word wider than a line
    /// breaks inside. No sentence ends with one lonely word when the lines above can give it
    /// company.
    pub fn wrap(
        &mut self,
        p: &mut dyn Painter,
        text: &str,
        size: f32,
        weight: Weight,
        max_w: f32,
        max_lines: usize,
    ) -> Vec<(usize, usize)> {
        const LONELY: f32 = 0.34;
        let (mut lines, words) = self.wrap_full(p, text, size, weight, max_w, max_lines);
        if lines.len() < 2 || !words || weight == Weight::Mono {
            return lines;
        }
        let mut last = self.last_w(p, text, size, weight, &lines);
        let mut w = max_w;
        while last < max_w * LONELY && w > max_w * 0.6 {
            w -= max_w * 0.04;
            let (tried, words) = self.wrap_full(p, text, size, weight, w, max_lines);
            let end = self.last_w(p, text, size, weight, &tried);
            if tried.len() != lines.len() || !words || end > max_w {
                break;
            }
            (lines, last) = (tried, end);
        }
        lines
    }

    fn last_w(
        &mut self,
        p: &mut dyn Painter,
        text: &str,
        size: f32,
        weight: Weight,
        lines: &[(usize, usize)],
    ) -> f32 {
        let last = lines.last().copied();
        last.map_or(0.0, |(a, b)| self.width(p, &text[a..b], size, weight))
    }

    /// Every line as full as it gets. Also whether all words stayed whole.
    fn wrap_full(
        &mut self,
        p: &mut dyn Painter,
        text: &str,
        size: f32,
        weight: Weight,
        max_w: f32,
        max_lines: usize,
    ) -> (Vec<(usize, usize)>, bool) {
        let mut out = Vec::new();
        let mut words = true;
        let mut start = 0;
        while start < text.len() {
            if out.len() + 1 >= max_lines || self.width(p, &text[start..], size, weight) <= max_w {
                out.push((start, text.len()));
                break;
            }
            let mut end = start;
            for (i, c) in text[start..].char_indices() {
                if c == ' ' && i > 0 {
                    if self.width(p, &text[start..start + i], size, weight) > max_w {
                        break;
                    }
                    end = start + i;
                }
            }
            if end == start {
                // One long word: as many characters as fit, at least one.
                words = false;
                for (i, c) in text[start..].char_indices() {
                    let e = start + i + c.len_utf8();
                    if i > 0 && self.width(p, &text[start..e], size, weight) > max_w {
                        break;
                    }
                    end = e;
                }
            }
            out.push((start, end));
            start = end + (text[end..].len() - text[end..].trim_start().len());
        }
        (out, words)
    }

    /// Draws `text` at (x, y) clipped to `max_w` with a trailing ellipsis. Returns drawn width.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_fit(
        &mut self,
        p: &mut dyn Painter,
        x: f32,
        y: f32,
        text: &str,
        size: f32,
        weight: Weight,
        color: Rgba,
        max_w: f32,
    ) -> f32 {
        if max_w <= 0.0 {
            return 0.0;
        }
        match self.fit_len(p, text, size, weight, max_w) {
            None => {
                p.text(x, y, text, size, weight, color);
                self.width(p, text, size, weight)
            }
            Some(0) => 0.0,
            Some(b) => {
                self.scratch.clear();
                self.scratch.push_str(text[..b].trim_end());
                self.scratch.push_str(ELLIPSIS);
                let s = std::mem::take(&mut self.scratch);
                p.text(x, y, &s, size, weight, color);
                let w = self.width(p, &s, size, weight);
                self.scratch = s;
                w
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::testing::Recorder;

    #[test]
    fn caches_measurements() {
        let mut p = Recorder::default();
        let mut m = Measurer::default();
        let a = m.width(&mut p, "hello", 13.0, Weight::Regular);
        let b = m.width(&mut p, "hello", 13.0, Weight::Regular);
        assert_eq!(a, b);
        assert_eq!(p.measures, 1);
        m.width(&mut p, "hello", 13.0, Weight::Bold);
        assert_eq!(p.measures, 2);
    }

    #[test]
    fn ellipsis_fits() {
        let mut p = Recorder::default(); // 7 px per char
        let mut m = Measurer::default();
        assert_eq!(
            m.fit_len(&mut p, "short", 13.0, Weight::Regular, 100.0),
            None
        );
        let b = m
            .fit_len(&mut p, "a much longer title", 13.0, Weight::Regular, 50.0)
            .unwrap();
        // 50 px / 7 px = 7 chars including the ellipsis: "a much…" (trailing space trimmed).
        assert_eq!(b, 7);
        let w = m.draw_fit(
            &mut p,
            0.0,
            0.0,
            "a much longer title",
            13.0,
            Weight::Regular,
            Rgba([1.0; 4]),
            50.0,
        );
        assert!(w <= 50.0);
        assert_eq!(*p.texts().last().unwrap(), "a much…");
    }

    #[test]
    fn wraps_at_words_and_inside_long_ones() {
        let mut p = Recorder::default(); // 7 px per char
        let mut m = Measurer::default();
        let mut wrap = |s: &'static str, w: f32, n: usize| -> Vec<&'static str> {
            m.wrap(&mut p, s, 13.0, Weight::Regular, w, n)
                .into_iter()
                .map(|(a, b)| &s[a..b])
                .collect()
        };
        assert_eq!(wrap("one line", 100.0, 3), ["one line"]);
        assert_eq!(wrap("three short words", 80.0, 3), ["three short", "words"]);
        assert_eq!(wrap("a b c d", 22.0, 2), ["a b", "c d"]);
        assert_eq!(wrap("abcdefghij", 35.0, 3), ["abcde", "fghij"]);
        assert_eq!(wrap("많은 글자를 나눕니다", 60.0, 2).len(), 2);
        assert!(wrap("", 60.0, 2).is_empty());
    }

    #[test]
    fn no_sentence_ends_with_one_lonely_word() {
        let mut p = Recorder::default(); // 7 px per char
        let mut m = Measurer::default();
        let mut wrap = |s: &'static str, weight: Weight, n: usize| -> Vec<&'static str> {
            m.wrap(&mut p, s, 13.0, weight, 210.0, n)
                .into_iter()
                .map(|(a, b)| &s[a..b])
                .collect()
        };
        let s = "Three changed files are saved first.";
        let even = ["Three changed files are", "saved first."];
        assert_eq!(wrap(s, Weight::Regular, 4), even);
        assert_eq!(wrap(s, Weight::Regular, 2), even);
        // Code stays as full as it gets, and so does what is cut at its end.
        let full = ["Three changed files are saved", "first."];
        assert_eq!(wrap(s, Weight::Mono, 4), full);
        let long = "One two three four five six seven eight nine ten eleven twelve thirteen";
        assert_eq!(
            wrap(long, Weight::Regular, 2)[0],
            "One two three four five six"
        );
        // Another line is never the price.
        let two = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa bb";
        assert_eq!(wrap(two, Weight::Regular, 4).len(), 2);
    }

    #[test]
    fn ellipsis_multibyte_safe() {
        let mut p = Recorder::default();
        let mut m = Measurer::default();
        let t = "서버 빌드 로그 아주 긴 제목";
        let b = m.fit_len(&mut p, t, 13.0, Weight::Regular, 40.0).unwrap();
        assert!(t.is_char_boundary(b));
    }
}
