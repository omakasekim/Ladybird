//! Hint-mode label generation and incremental input matching.

/// Home-row-first alphabet.
pub const ALPHABET: &str = "asdfjklghqweruiopzxcvbnmty";

/// Return `n` distinct, prefix-free labels (no label is a prefix of another),
/// shortest possible and ordered nearest-to-start first.
///
/// - If `n <= 26`, all labels are single letters in [`ALPHABET`] order.
/// - Otherwise, uses `k` single-letter labels plus 2-letter labels whose first
///   character is drawn from the remaining `26 - k` letters, choosing `k` as
///   large as possible such that `k + (26 - k) * 26 >= n`.
/// - If `n > 26 * 26`, returns at most `26 * 26` two-letter labels (truncated).
pub fn labels(n: usize) -> Vec<String> {
    if n == 0 {
        return Vec::new();
    }

    let chars: Vec<char> = ALPHABET.chars().collect();
    let base = chars.len();
    let max_labels = base * base;
    let target = n.min(max_labels);

    if target <= base {
        return chars.iter().take(target).map(char::to_string).collect();
    }

    // k + (base - k) * base = base^2 - k * (base - 1) >= target
    let singles = (max_labels - target) / (base - 1);
    let mut out = Vec::with_capacity(target);

    for &c in &chars[..singles] {
        out.push(c.to_string());
    }

    'outer: for &first in &chars[singles..] {
        for &second in &chars {
            if out.len() >= target {
                break 'outer;
            }
            let mut label = String::with_capacity(2);
            label.push(first);
            label.push(second);
            out.push(label);
        }
    }

    out
}

/// Incremental matcher state for hint mode.
#[derive(Debug, Default, Clone)]
pub struct HintInput {
    pub typed: String,
}

/// Result of feeding a character to [`HintInput::push`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HintResult {
    /// Still ambiguous; keep only labels starting with `typed`.
    Pending,
    /// Exactly this label index was chosen.
    Chosen(usize),
    /// No label starts with the typed text (caller exits hint mode).
    NoMatch,
}

impl HintInput {
    /// Append `c` (lowercased) to `typed` and match against `labels`.
    pub fn push(&mut self, c: char, labels: &[String]) -> HintResult {
        for lc in c.to_lowercase() {
            self.typed.push(lc);
        }

        let mut match_count = 0usize;
        let mut exact_index = None;
        for (idx, label) in labels.iter().enumerate() {
            if label.starts_with(self.typed.as_str()) {
                match_count += 1;
                if label == &self.typed {
                    exact_index = Some(idx);
                }
            }
        }

        match (match_count, exact_index) {
            (0, _) => HintResult::NoMatch,
            (1, Some(idx)) => HintResult::Chosen(idx),
            _ => HintResult::Pending,
        }
    }

    /// Remove the last typed character, if any.
    pub fn backspace(&mut self) {
        self.typed.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn assert_unique_and_prefix_free(ls: &[String]) {
        let set: HashSet<&str> = ls.iter().map(String::as_str).collect();
        assert_eq!(set.len(), ls.len(), "labels must be unique");
        for (i, a) in ls.iter().enumerate() {
            for (j, b) in ls.iter().enumerate() {
                if i != j {
                    assert!(!b.starts_with(a.as_str()), "{a:?} is a prefix of {b:?}");
                }
            }
        }
    }

    #[test]
    fn alphabet_has_26_unique_lowercase_ascii_letters() {
        assert_eq!(ALPHABET.len(), 26);
        let set: HashSet<char> = ALPHABET.chars().collect();
        assert_eq!(set.len(), 26);
        assert!(ALPHABET.bytes().all(|b| b.is_ascii_lowercase()));
    }

    #[test]
    fn labels_zero_is_empty() {
        assert!(labels(0).is_empty());
    }

    #[test]
    fn labels_five() {
        let ls = labels(5);
        assert_eq!(ls, vec!["a", "s", "d", "f", "j"]);
        assert_unique_and_prefix_free(&ls);
    }

    #[test]
    fn labels_26_all_single_in_order() {
        let ls = labels(26);
        assert_eq!(ls.len(), 26);
        assert!(ls.iter().all(|l| l.len() == 1));
        let expected: Vec<String> = ALPHABET.chars().map(|c| c.to_string()).collect();
        assert_eq!(ls, expected);
        assert_unique_and_prefix_free(&ls);
    }

    #[test]
    fn labels_27_minimal_and_prefix_free() {
        let ls = labels(27);
        assert_eq!(ls.len(), 27);
        assert_unique_and_prefix_free(&ls);
        let singles = ls.iter().filter(|l| l.len() == 1).count();
        let doubles = ls.iter().filter(|l| l.len() == 2).count();
        assert_eq!(singles, 25);
        assert_eq!(doubles, 2);
        // Verify singles come first (nearest-to-start ordering).
        assert!(ls[..25].iter().all(|l| l.len() == 1));
        assert!(ls[25..].iter().all(|l| l.len() == 2));
        assert_eq!(ls[25], "ya");
        assert_eq!(ls[26], "ys");
    }

    #[test]
    fn labels_boundary_51_and_52() {
        let l51 = labels(51);
        assert_eq!(l51.len(), 51);
        assert_eq!(l51.iter().filter(|l| l.len() == 1).count(), 25);
        assert_unique_and_prefix_free(&l51);

        let l52 = labels(52);
        assert_eq!(l52.len(), 52);
        assert_eq!(l52.iter().filter(|l| l.len() == 1).count(), 24);
        assert_unique_and_prefix_free(&l52);
    }

    #[test]
    fn labels_676_700_and_1000_truncated() {
        for n in [676, 700, 1000] {
            let ls = labels(n);
            assert_eq!(ls.len(), 676);
            assert!(ls.iter().all(|l| l.len() == 2));
            assert_eq!(ls[0], "aa");
            assert_eq!(ls[675], "yy");
            assert_unique_and_prefix_free(&ls);
        }
    }

    #[test]
    fn hint_input_single_and_uppercase() {
        let ls = labels(5);
        let mut input = HintInput::default();
        assert_eq!(input.push('D', &ls), HintResult::Chosen(2));
        assert_eq!(input.typed, "d");
    }

    #[test]
    fn hint_input_two_letter_pending_backspace_choose() {
        let ls = labels(30);
        let mut input = HintInput::default();
        // 'y' starts the 2-letter labels at indices 25..30.
        assert_eq!(input.push('Y', &ls), HintResult::Pending);
        assert_eq!(input.typed, "y");
        // Narrow to no match, then backspace and choose 'ys' (index 26).
        assert_eq!(input.push('z', &ls), HintResult::NoMatch);
        assert_eq!(input.typed, "yz");
        input.backspace();
        assert_eq!(input.typed, "y");
        assert_eq!(input.push('S', &ls), HintResult::Chosen(26));
        assert_eq!(input.typed, "ys");
    }

    #[test]
    fn hint_input_no_match_and_empty_backspace() {
        let ls = labels(3);
        let mut input = HintInput::default();
        input.backspace();
        assert_eq!(input.typed, "");
        assert_eq!(input.push('z', &ls), HintResult::NoMatch);

        let empty: Vec<String> = Vec::new();
        let mut input2 = HintInput::default();
        assert_eq!(input2.push('a', &empty), HintResult::NoMatch);
    }

    #[test]
    fn hint_input_ambiguous_exact_stays_pending() {
        let ls = vec!["a".to_string(), "as".to_string()];
        let mut input = HintInput::default();
        assert_eq!(input.push('a', &ls), HintResult::Pending);
        assert_eq!(input.push('s', &ls), HintResult::Chosen(1));
    }
}
