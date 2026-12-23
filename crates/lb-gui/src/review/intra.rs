//! What changed inside a changed line. A run of deletions followed by additions is aligned line
//! by line (similar lines face each other), and each aligned pair is compared word by word, so
//! the diff can mark the words that differ instead of only tinting whole lines.
//!
//! Everything is bounded: alignment compares 128-bit fingerprints and falls back to pairing in
//! order for big runs, and the word comparison marks the whole middle of a line that is too
//! long to compare.

use std::ops::Range;

/// Runs up to this many (deletions × additions) are aligned by similarity.
const ALIGN_MAX: usize = 1_024;
/// Fingerprint similarity from which two lines count as versions of one line.
const SIMILAR: f32 = 0.34;
/// Word comparison table size (old words × new words).
const WORDS_MAX: usize = 40_000;

/// One row of an aligned run: indexes into the deletions and the additions, and whether the two
/// lines are versions of each other (worth marking the words that differ).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Aligned {
    pub del: Option<usize>,
    pub add: Option<usize>,
    pub similar: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Class {
    Word,
    Space,
    Other,
}

fn class(c: char) -> Class {
    if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else if c.is_whitespace() {
        Class::Space
    } else {
        Class::Other
    }
}

/// Splits `s` into words, runs of blanks and single other characters.
fn tokens(s: &str) -> Vec<Range<usize>> {
    let mut v: Vec<Range<usize>> = Vec::new();
    let mut last = Class::Other;
    for (i, c) in s.char_indices() {
        let k = class(c);
        let end = i + c.len_utf8();
        match v.last_mut() {
            Some(r) if k == last && k != Class::Other => r.end = end,
            _ => v.push(i..end),
        }
        last = k;
    }
    v
}

/// The words of a line as a 128-bit set.
fn fingerprint(s: &str) -> u128 {
    let mut out = 0u128;
    let mut h = 0u32;
    let mut in_word = false;
    let mut set = |h: u32| out |= 1 << (h.wrapping_mul(0x9E37_79B1) >> 25);
    for c in s.chars() {
        if class(c) == Class::Word {
            h = h.wrapping_mul(31).wrapping_add(c as u32 + 7);
            in_word = true;
            continue;
        }
        if in_word {
            set(h);
            in_word = false;
            h = 0;
        }
    }
    if in_word {
        set(h);
    }
    out
}

fn similarity(a: u128, b: u128) -> f32 {
    let all = (a | b).count_ones();
    if all == 0 {
        // Only punctuation or blanks on both sides.
        return SIMILAR;
    }
    (a & b).count_ones() as f32 / all as f32
}

/// Aligns a run of deletions with the additions that follow it. Every index appears once, in
/// order on both sides.
pub fn align(dels: &[&str], adds: &[&str]) -> Vec<Aligned> {
    let (n, m) = (dels.len(), adds.len());
    let mut out = Vec::with_capacity(n.max(m));
    if n == 0 || m == 0 || n * m > ALIGN_MAX {
        gap(&mut out, 0..n, 0..m, n > 0 && m > 0);
        return out;
    }
    let a: Vec<u128> = dels.iter().map(|s| fingerprint(s)).collect();
    let b: Vec<u128> = adds.iter().map(|s| fingerprint(s)).collect();
    // best[i][j]: the highest total similarity of dels[i..] and adds[j..].
    let w = m + 1;
    let mut best = vec![0f32; (n + 1) * w];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            let s = similarity(a[i], b[j]);
            let pair = if s >= SIMILAR {
                s + best[(i + 1) * w + j + 1]
            } else {
                0.0
            };
            best[i * w + j] = pair.max(best[(i + 1) * w + j]).max(best[i * w + j + 1]);
        }
    }
    let (mut i, mut j) = (0, 0);
    let (mut gi, mut gj) = (0, 0);
    while i < n && j < m {
        let s = similarity(a[i], b[j]);
        let here = best[i * w + j];
        if s >= SIMILAR && here <= s + best[(i + 1) * w + j + 1] + 1e-4 {
            gap(&mut out, gi..i, gj..j, false);
            out.push(Aligned {
                del: Some(i),
                add: Some(j),
                similar: true,
            });
            i += 1;
            j += 1;
            (gi, gj) = (i, j);
        } else if best[(i + 1) * w + j] >= best[i * w + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    gap(&mut out, gi..n, gj..m, false);
    out
}

/// Lines without a counterpart, side by side in order.
fn gap(out: &mut Vec<Aligned>, d: Range<usize>, a: Range<usize>, similar: bool) {
    for k in 0..d.len().max(a.len()) {
        let del = (d.start + k < d.end).then(|| d.start + k);
        let add = (a.start + k < a.end).then(|| a.start + k);
        out.push(Aligned {
            del,
            add,
            similar: similar && del.is_some() && add.is_some(),
        });
    }
}

/// Byte ranges that differ between two versions of a line: (in `old`, in `new`). Both are empty
/// when nothing useful can be marked: the lines are equal, or so different that marking would
/// cover nearly everything.
pub fn changes(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    if old == new {
        return (Vec::new(), Vec::new());
    }
    let (a, b) = (tokens(old), tokens(new));
    let same = |i: usize, j: usize| old[a[i].clone()] == new[b[j].clone()];
    let mut lead = 0;
    while lead < a.len() && lead < b.len() && same(lead, lead) {
        lead += 1;
    }
    let mut tail = 0;
    while tail < a.len() - lead
        && tail < b.len() - lead
        && same(a.len() - 1 - tail, b.len() - 1 - tail)
    {
        tail += 1;
    }
    let (n, m) = (a.len() - lead - tail, b.len() - lead - tail);
    let mut keep_a = vec![false; a.len()];
    let mut keep_b = vec![false; b.len()];
    keep_a[..lead].fill(true);
    keep_b[..lead].fill(true);
    keep_a[lead + n..].fill(true);
    keep_b[lead + m..].fill(true);
    if n > 0 && m > 0 && n * m <= WORDS_MAX {
        // Longest common subsequence of the middle, words weighing more than punctuation so a
        // shared name wins over a shared comma.
        let w = m + 1;
        let mut t = vec![0u32; (n + 1) * w];
        let weight = |i: usize| match class(old[a[i].clone()].chars().next().unwrap_or(' ')) {
            Class::Word => 4 + a[i].len().min(12) as u32,
            Class::Space => 1,
            Class::Other => 2,
        };
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                t[i * w + j] = if same(lead + i, lead + j) {
                    weight(lead + i) + t[(i + 1) * w + j + 1]
                } else {
                    t[(i + 1) * w + j].max(t[i * w + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n && j < m {
            if same(lead + i, lead + j) {
                keep_a[lead + i] = true;
                keep_b[lead + j] = true;
                i += 1;
                j += 1;
            } else if t[(i + 1) * w + j] >= t[i * w + j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
    // How much of the lines' words is shared? Marking most of a line says nothing.
    let words = |s: &str, r: &[Range<usize>], keep: &[bool], only_kept: bool| -> usize {
        r.iter()
            .zip(keep)
            .filter(|(_, k)| **k || !only_kept)
            .map(|(r, _)| s[r.clone()].trim().len())
            .sum()
    };
    let total = words(old, &a, &keep_a, false) + words(new, &b, &keep_b, false);
    let kept = words(old, &a, &keep_a, true) + words(new, &b, &keep_b, true);
    if total > 0 && (kept * 10) < total * 3 {
        return (Vec::new(), Vec::new());
    }
    (ranges(old, &a, &keep_a), ranges(new, &b, &keep_b))
}

/// The tokens not kept, joined over blanks between two of them.
fn ranges(s: &str, toks: &[Range<usize>], keep: &[bool]) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for (r, _) in toks.iter().zip(keep).filter(|(_, k)| !**k) {
        match out.last_mut() {
            Some(l) if s[l.end..r.start].chars().all(char::is_whitespace) => l.end = r.end,
            _ => out.push(r.clone()),
        }
    }
    // Blanks at the ends of a changed phrase are not worth marking; a change that is only
    // blanks is.
    for r in &mut out {
        let part = &s[r.clone()];
        if !part.trim().is_empty() {
            let end = r.start + part.trim_end().len();
            *r = end - part.trim().len()..end;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked(old: &str, new: &str) -> (Vec<String>, Vec<String>) {
        let (a, b) = changes(old, new);
        (
            a.into_iter().map(|r| old[r].to_string()).collect(),
            b.into_iter().map(|r| new[r].to_string()).collect(),
        )
    }

    #[test]
    fn marks_the_words_that_differ() {
        let (a, b) = marked("    println!(\"hi\");", "    println!(\"hello\"); // greet");
        assert_eq!(a, ["hi"]);
        assert_eq!(b, ["hello", "// greet"]);
        let (a, b) = marked("let x = foo(a, b);", "let x = foo(a, c, b);");
        assert!(a.is_empty(), "{a:?}");
        assert_eq!(b.concat().replace(' ', ""), "c,", "{b:?}");
        // Whitespace only.
        let (a, b) = marked("  x = 1", "    x = 1");
        assert_eq!((a, b), (vec!["  ".into()], vec!["    ".into()]));
        // Korean words and marks stay whole.
        let (a, b) = marked("이름 = 가나다", "이름 = 라마바");
        assert_eq!((a, b), (vec!["가나다".into()], vec!["라마바".into()]));
    }

    #[test]
    fn unrelated_or_equal_lines_are_not_marked() {
        assert_eq!(marked("same", "same"), (vec![], vec![]));
        assert_eq!(
            marked("return compute(alpha);", "for item in other_list {"),
            (vec![], vec![])
        );
        assert_eq!(marked("", "new"), (vec![], vec![]));
    }

    #[test]
    fn similar_lines_face_each_other() {
        let p = |d, a| Aligned {
            del: d,
            add: a,
            similar: d.is_some() && a.is_some(),
        };
        // An inserted line before the edited one does not shift the pairs.
        let v = align(
            &["let total = count(a);", "print(total);"],
            &[
                "// how many there are",
                "let total = count_all(a);",
                "print(total, end);",
            ],
        );
        assert_eq!(
            v,
            [p(None, Some(0)), p(Some(0), Some(1)), p(Some(1), Some(2))]
        );
        // Nothing alike: laid side by side, unmarked.
        let v = align(&["aaa bbb", "ccc ddd"], &["xxx yyy"]);
        assert_eq!(v.len(), 2);
        assert!(v.iter().all(|r| !r.similar));
        assert_eq!((v[0].del, v[0].add), (Some(0), Some(0)));
        assert_eq!((v[1].del, v[1].add), (Some(1), None));
        assert!(align(&[], &[]).is_empty());
    }

    #[test]
    fn every_line_appears_once_and_in_order() {
        let texts: Vec<String> = (0..90)
            .map(|i| format!("let v{} = f({});", i % 7, (i * 13) % 11))
            .collect();
        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        for (n, m) in [(1, 1), (3, 9), (9, 3), (20, 20), (31, 33), (45, 45), (0, 5)] {
            let v = align(&refs[..n], &refs[45..45 + m]);
            let d: Vec<usize> = v.iter().filter_map(|r| r.del).collect();
            let a: Vec<usize> = v.iter().filter_map(|r| r.add).collect();
            assert_eq!(d, (0..n).collect::<Vec<_>>(), "{n}x{m}");
            assert_eq!(a, (0..m).collect::<Vec<_>>(), "{n}x{m}");
        }
    }

    #[test]
    fn ranges_are_ordered_and_on_char_boundaries() {
        let lines = [
            "",
            " ",
            "한글 e\u{301} 👨\u{200d}👩 x",
            "한글 e 👨 y",
            "a.b.c(d)",
            "a,b,c[d]",
            "\t\tif x { y }",
        ];
        for a in lines {
            for b in lines {
                let (x, y) = changes(a, b);
                for (s, v) in [(a, x), (b, y)] {
                    let mut at = 0;
                    for r in v {
                        assert!(r.start >= at && r.end > r.start, "{a:?} {b:?}");
                        assert!(s.get(r.clone()).is_some());
                        at = r.end;
                    }
                }
            }
        }
    }

    #[test]
    fn very_long_lines_stay_cheap() {
        let a = "x, ".repeat(20_000);
        let b = "y, ".repeat(20_000);
        let t = std::time::Instant::now();
        let _ = changes(&a, &b);
        // Bounded work, not a speed claim: an unbounded table would need 1.6 billion cells.
        assert!(t.elapsed().as_secs() < 5);
    }
}
