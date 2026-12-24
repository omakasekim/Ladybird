//! A small, allocation-free (after warm-up) fuzzy scorer for the picker and the palette.
//!
//! The query is split on whitespace into terms; every term must match the candidate as a
//! case-insensitive subsequence. Each term is scored with a small dynamic program (best
//! alignment, not greedy) that rewards word-boundary starts and consecutive runs and
//! penalises gaps. Candidates are short (titles, labels), so O(len(term) * len(candidate)) is cheap.

const MATCH: i32 = 16;
const BOUNDARY: i32 = 10;
const FIRST_CHAR: i32 = 6;
const CONSECUTIVE: i32 = 8;
const GAP_START: i32 = 6;
const GAP_EXTEND: i32 = 1;
const EXACT_CASE: i32 = 1;
const NEG: i32 = i32::MIN / 4;

#[derive(Default)]
pub struct Matcher {
    /// Lowercased query terms; `raw_terms` keeps original case for the exact-case bonus.
    terms: Vec<Vec<char>>,
    raw_terms: Vec<Vec<char>>,
    cand: Vec<char>,
    lower: Vec<char>,
    bonus: Vec<i32>,
    prev: Vec<i32>,
    cur: Vec<i32>,
    /// Bonus of the first char of the run ending at each column (runs inherit it).
    prev_run: Vec<i32>,
    cur_run: Vec<i32>,
    query: String,
}

fn lower(c: char) -> char {
    if c.is_ascii() {
        c.to_ascii_lowercase()
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

fn is_sep(c: char) -> bool {
    matches!(
        c,
        ' ' | '-' | '_' | '.' | '/' | '\\' | ':' | '·' | '(' | '[' | '@' | ','
    )
}

impl Matcher {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the query. Cheap when unchanged.
    pub fn set_query(&mut self, q: &str) {
        if q == self.query {
            return;
        }
        self.query.clear();
        self.query.push_str(q);
        self.terms.clear();
        self.raw_terms.clear();
        for t in q.split_whitespace() {
            self.raw_terms.push(t.chars().collect());
            self.terms.push(t.chars().map(lower).collect());
        }
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// Score of `candidate` against the current query, or `None` if it does not match.
    /// An empty query matches everything with score 0. Higher is better.
    pub fn score(&mut self, candidate: &str) -> Option<i32> {
        if self.terms.is_empty() {
            return Some(0);
        }
        self.cand.clear();
        self.cand.extend(candidate.chars());
        self.lower.clear();
        self.lower.extend(self.cand.iter().map(|&c| lower(c)));
        let n = self.cand.len();
        self.bonus.clear();
        for j in 0..n {
            let c = self.cand[j];
            let b = if j == 0 {
                BOUNDARY + FIRST_CHAR
            } else {
                let p = self.cand[j - 1];
                if is_sep(p)
                    || (p.is_lowercase() && c.is_uppercase())
                    || (!p.is_ascii_digit() && c.is_ascii_digit())
                {
                    BOUNDARY
                } else {
                    0
                }
            };
            self.bonus.push(b);
        }
        let mut total = 0;
        for ti in 0..self.terms.len() {
            total += self.score_term(ti)?;
        }
        // Prefer shorter candidates on ties.
        Some(total * 4 - (n as i32).min(200) / 4)
    }

    fn score_term(&mut self, ti: usize) -> Option<i32> {
        let term = &self.terms[ti];
        let raw = &self.raw_terms[ti];
        let n = self.lower.len();
        let m = term.len();
        if m == 0 || m > n {
            return None;
        }
        // Quick subsequence rejection.
        let mut k = 0;
        for &c in &self.lower {
            if c == term[k] {
                k += 1;
                if k == m {
                    break;
                }
            }
        }
        if k < m {
            return None;
        }
        self.prev.clear();
        self.prev.resize(n, NEG);
        self.cur.clear();
        self.cur.resize(n, NEG);
        self.prev_run.clear();
        self.prev_run.resize(n, 0);
        self.cur_run.clear();
        self.cur_run.resize(n, 0);
        for i in 0..m {
            // Best gapped score of term[..i] ending at a column at least two before j.
            let mut carry = NEG;
            for j in 0..n {
                if i > 0 && j >= 2 {
                    let start = self.prev[j - 2];
                    let ext = if carry > NEG { carry - GAP_EXTEND } else { NEG };
                    let st = if start > NEG { start - GAP_START } else { NEG };
                    carry = ext.max(st);
                }
                let mut h = NEG;
                let mut run = 0;
                if self.lower[j] == term[i] {
                    let base = MATCH
                        + if self.cand[j] == raw[i] {
                            EXACT_CASE
                        } else {
                            0
                        };
                    if i == 0 {
                        // Leading gap: a mild penalty so earlier matches win ties.
                        h = base + self.bonus[j] - (j as i32).min(16) / 4;
                        run = self.bonus[j];
                    } else if j > 0 {
                        let diag = self.prev[j - 1];
                        // A consecutive char inherits the bonus of its run's first char.
                        let rb = self.bonus[j].max(self.prev_run[j - 1]).max(CONSECUTIVE);
                        let from_run = if diag > NEG { diag + rb } else { NEG };
                        let from_gap = if carry > NEG {
                            carry + self.bonus[j]
                        } else {
                            NEG
                        };
                        if from_run >= from_gap && from_run > NEG {
                            h = from_run + base;
                            run = rb;
                        } else if from_gap > NEG {
                            h = from_gap + base;
                            run = self.bonus[j];
                        }
                    }
                }
                self.cur[j] = h;
                self.cur_run[j] = run;
            }
            std::mem::swap(&mut self.prev, &mut self.cur);
            std::mem::swap(&mut self.prev_run, &mut self.cur_run);
        }
        let best = self.prev.iter().copied().max().unwrap_or(NEG);
        (best > NEG).then_some(best)
    }

    /// Filters `items`, writing `(index, score)` into `out`, best first (stable on ties).
    /// With an empty query every item is kept in its original order.
    pub fn rank<'a>(&mut self, items: impl Iterator<Item = &'a str>, out: &mut Vec<(u32, i32)>) {
        self.rank_with_bonus(items, |_| 0, out);
    }

    /// Like [`Matcher::rank`], adding `bonus(index)` to each match's fuzzy score when the query
    /// is non-empty. Ties break stably by original index.
    pub fn rank_with_bonus<'a>(
        &mut self,
        items: impl Iterator<Item = &'a str>,
        mut bonus: impl FnMut(usize) -> i32,
        out: &mut Vec<(u32, i32)>,
    ) {
        out.clear();
        for (i, s) in items.enumerate() {
            if let Some(sc) = self.score(s) {
                let final_sc = if self.terms.is_empty() {
                    sc
                } else {
                    sc.saturating_add(bonus(i))
                };
                out.push((i as u32, final_sc));
            }
        }
        if !self.terms.is_empty() {
            out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sc(q: &str, c: &str) -> Option<i32> {
        let mut m = Matcher::new();
        m.set_query(q);
        m.score(c)
    }

    fn order(q: &str, items: &[&str]) -> Vec<String> {
        let mut m = Matcher::new();
        m.set_query(q);
        let mut out = Vec::new();
        m.rank(items.iter().copied(), &mut out);
        out.iter()
            .map(|(i, _)| items[*i as usize].to_string())
            .collect()
    }

    #[test]
    fn subsequence_required() {
        assert!(sc("spr", "split.right").is_some());
        assert!(sc("xyz", "split.right").is_none());
        assert!(sc("rs", "split.right").is_none(), "order matters");
        assert!(sc("splitrightt", "split.right").is_none());
    }

    #[test]
    fn empty_query_matches_all_in_order() {
        assert_eq!(sc("", "anything"), Some(0));
        assert_eq!(sc("   ", "anything"), Some(0));
        assert_eq!(order("", &["b", "a", "c"]), vec!["b", "a", "c"]);
    }

    #[test]
    fn case_insensitive_and_unicode() {
        assert!(sc("TAB", "tab.new").is_some());
        assert!(sc("éco", "École build").is_some());
        assert!(sc("빌드", "서버 빌드 로그").is_some());
    }

    #[test]
    fn boundaries_beat_middles() {
        assert_eq!(order("sr", &["sorry", "split.right"])[0], "split.right");
        assert!(sc("fb", "fooBar").unwrap() > sc("fb", "foobar").unwrap());
    }

    #[test]
    fn consecutive_beats_scattered() {
        assert_eq!(order("tab", &["t-a-b", "tab.new"])[0], "tab.new");
        assert_eq!(order("new", &["n_e_w thing", "tab.new"])[0], "tab.new");
    }

    #[test]
    fn prefix_and_shorter_win_ties() {
        assert_eq!(
            order("tab", &["tab.close.others", "tab.close"])[0],
            "tab.close"
        );
        assert_eq!(
            order("pal", &["open palette", "palette.open"])[0],
            "palette.open"
        );
    }

    #[test]
    fn dp_finds_best_alignment_not_greedy() {
        // Greedy would take the first 'a'; the best alignment uses the run "ab" at a boundary.
        assert!(sc("ab", "xaxx-ab").unwrap() > sc("ab", "xaxxxb").unwrap());
    }

    #[test]
    fn multiple_terms_all_must_match() {
        assert!(sc("main agent", "main / agents / claude").is_some());
        assert!(sc("main zzz", "main / agents").is_none());
        assert_eq!(
            order(
                "srv tests",
                &["build / tests", "srv / tests", "srv / build"]
            )[0],
            "srv / tests"
        );
    }

    #[test]
    fn reuse_across_queries() {
        let mut m = Matcher::new();
        m.set_query("ab");
        assert!(m.score("ab").is_some());
        m.set_query("zz");
        assert!(m.score("ab").is_none());
        m.set_query("");
        assert!(m.is_empty());
    }

    #[test]
    fn fast_enough() {
        let items: Vec<String> = (0..5000)
            .map(|i| {
                format!(
                    "server-{} / session {} / tab {} / pane label-{}",
                    i % 7,
                    i % 31,
                    i,
                    i * 13
                )
            })
            .collect();
        let mut m = Matcher::new();
        m.set_query("se 12 lab");
        let mut out = Vec::new();
        // Generous bound for debug builds; release is far faster. The computer may be busy with
        // something else in the middle of one measurement, but hardly of all of them.
        let mut took = Vec::new();
        for _ in 0..8 {
            let t = std::time::Instant::now();
            m.rank(items.iter().map(String::as_str), &mut out);
            took.push(t.elapsed());
            assert!(!out.is_empty());
            if took.last().unwrap().as_millis() < 500 {
                return;
            }
        }
        panic!("{took:?}");
    }
}
