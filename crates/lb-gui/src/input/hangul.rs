//! Hangul syllables and the letters they are written with.
//!
//! An input method that cannot be switched off goes on composing with letters that were used already, as
//! the second key of a sequence for example (app/hand.rs). To take them out again a syllable is taken
//! apart here, and put together from the letters that remain.

/// The first consonants of a syllable, in the order of Unicode.
const LEADS: [char; 19] = [
    'ㄱ', 'ㄲ', 'ㄴ', 'ㄷ', 'ㄸ', 'ㄹ', 'ㅁ', 'ㅂ', 'ㅃ', 'ㅅ', 'ㅆ', 'ㅇ', 'ㅈ', 'ㅉ', 'ㅊ', 'ㅋ',
    'ㅌ', 'ㅍ', 'ㅎ',
];
const VOWELS: [char; 21] = [
    'ㅏ', 'ㅐ', 'ㅑ', 'ㅒ', 'ㅓ', 'ㅔ', 'ㅕ', 'ㅖ', 'ㅗ', 'ㅘ', 'ㅙ', 'ㅚ', 'ㅛ', 'ㅜ', 'ㅝ', 'ㅞ',
    'ㅟ', 'ㅠ', 'ㅡ', 'ㅢ', 'ㅣ',
];
/// The last consonants. A syllable without one comes before them.
const TAILS: [char; 27] = [
    'ㄱ', 'ㄲ', 'ㄳ', 'ㄴ', 'ㄵ', 'ㄶ', 'ㄷ', 'ㄹ', 'ㄺ', 'ㄻ', 'ㄼ', 'ㄽ', 'ㄾ', 'ㄿ', 'ㅀ', 'ㅁ',
    'ㅂ', 'ㅄ', 'ㅅ', 'ㅆ', 'ㅇ', 'ㅈ', 'ㅊ', 'ㅋ', 'ㅌ', 'ㅍ', 'ㅎ',
];
/// Letters that are typed as two.
const PAIRS: [(char, char, char); 18] = [
    ('ㅗ', 'ㅏ', 'ㅘ'),
    ('ㅗ', 'ㅐ', 'ㅙ'),
    ('ㅗ', 'ㅣ', 'ㅚ'),
    ('ㅜ', 'ㅓ', 'ㅝ'),
    ('ㅜ', 'ㅔ', 'ㅞ'),
    ('ㅜ', 'ㅣ', 'ㅟ'),
    ('ㅡ', 'ㅣ', 'ㅢ'),
    ('ㄱ', 'ㅅ', 'ㄳ'),
    ('ㄴ', 'ㅈ', 'ㄵ'),
    ('ㄴ', 'ㅎ', 'ㄶ'),
    ('ㄹ', 'ㄱ', 'ㄺ'),
    ('ㄹ', 'ㅁ', 'ㄻ'),
    ('ㄹ', 'ㅂ', 'ㄼ'),
    ('ㄹ', 'ㅅ', 'ㄽ'),
    ('ㄹ', 'ㅌ', 'ㄾ'),
    ('ㄹ', 'ㅍ', 'ㄿ'),
    ('ㄹ', 'ㅎ', 'ㅀ'),
    ('ㅂ', 'ㅅ', 'ㅄ'),
];

/// The letter that two letters make.
pub fn pair(a: char, b: char) -> Option<char> {
    PAIRS.iter().find(|p| (p.0, p.1) == (a, b)).map(|p| p.2)
}

/// The two letters that `c` is typed as.
pub fn split(c: char) -> Option<(char, char)> {
    PAIRS.iter().find(|p| p.2 == c).map(|p| (p.0, p.1))
}

/// Letters and what is on the same key with shift.
const DOUBLED: [(char, char); 7] = [
    ('ㄱ', 'ㄲ'),
    ('ㄷ', 'ㄸ'),
    ('ㅂ', 'ㅃ'),
    ('ㅅ', 'ㅆ'),
    ('ㅈ', 'ㅉ'),
    ('ㅐ', 'ㅒ'),
    ('ㅔ', 'ㅖ'),
];

/// ㄲ for ㄱ.
pub fn doubled(c: char) -> Option<char> {
    DOUBLED.iter().find(|m| m.0 == c).map(|m| m.1)
}

pub fn is_doubled(c: char) -> bool {
    DOUBLED.iter().any(|m| m.1 == c)
}

pub fn is_vowel(c: char) -> bool {
    VOWELS.contains(&c)
}

/// Can `c` stand at the end of a syllable?
pub fn is_tail(c: char) -> bool {
    TAILS.contains(&c)
}

/// The syllable of these letters.
pub fn syllable(lead: char, vowel: char, tail: Option<char>) -> Option<char> {
    let nth = |set: &[char], c: char| set.iter().position(|x| *x == c);
    let l = nth(&LEADS, lead)?;
    let v = nth(&VOWELS, vowel)?;
    let t = tail.map_or(Some(0), |t| Some(nth(&TAILS, t)? + 1))?;
    char::from_u32('가' as u32 + ((l * 21 + v) * 28 + t) as u32)
}

/// The letters of `text` as they are typed: ㄱㅗㅏㄴ for 관. What is not Hangul stays as it is.
pub fn letters(text: &str) -> Vec<char> {
    let mut all = Vec::new();
    let mut add = |c| match split(c) {
        Some((a, b)) => all.extend([a, b]),
        None => all.push(c),
    };
    for c in text.chars() {
        if !('가'..='힣').contains(&c) {
            add(c);
            continue;
        }
        let n = c as usize - '가' as usize;
        add(LEADS[n / 28 / 21]);
        add(VOWELS[n / 28 % 21]);
        // None is the first of the 28.
        if let Some(t) = (n % 28).checked_sub(1) {
            add(TAILS[t]);
        }
    }
    all
}

/// Letters in the order in which they were typed, put together: the finished text, and the syllable that
/// the next letter can still belong to.
pub fn compose(letters: &[char]) -> (String, String) {
    let mut s = Syllable::default();
    let mut done = String::new();
    for c in letters {
        done += &s.add(*c);
    }
    (done, s.text())
}

/// The syllable that is being written, in the usual (2-set) layout.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Syllable {
    lead: Option<char>,
    vowel: Option<char>,
    tail: Option<char>,
}

impl Syllable {
    pub fn text(&self) -> String {
        let whole = self.lead.zip(self.vowel);
        match whole.and_then(|(l, v)| syllable(l, v, self.tail)) {
            Some(c) => c.to_string(),
            None => self.lead.iter().chain(&self.vowel).collect(),
        }
    }

    /// One more letter. What is finished with it.
    pub fn add(&mut self, c: char) -> String {
        if is_vowel(c) {
            return self.add_vowel(c);
        }
        if self.lead.is_some() && self.vowel.is_some() {
            let tail = match self.tail {
                None => Some(c).filter(|c| is_tail(*c)),
                Some(t) => pair(t, c),
            };
            if tail.is_some() {
                self.tail = tail;
                return String::new();
            }
        }
        self.next(Some(c), None)
    }

    fn add_vowel(&mut self, c: char) -> String {
        if let Some(t) = self.tail {
            // The last consonant belongs to the next syllable.
            let (stays, goes) = split(t).map_or((None, t), |(a, b)| (Some(a), b));
            self.tail = stays;
            return self.next(Some(goes), Some(c));
        }
        let both = match self.vowel {
            // Nothing but a consonant goes together with a vowel.
            None if self.lead.is_none_or(|l| LEADS.contains(&l)) => Some(c),
            None => None,
            Some(v) => pair(v, c),
        };
        if both.is_some() {
            self.vowel = both;
            return String::new();
        }
        self.next(None, Some(c))
    }

    /// Begins the next syllable. The finished one.
    fn next(&mut self, lead: Option<char>, vowel: Option<char>) -> String {
        let done = self.text();
        *self = Syllable {
            lead,
            vowel,
            tail: None,
        };
        done
    }

    /// Takes the last letter back. False when there is none.
    #[cfg(all(test, target_os = "macos"))]
    pub fn back(&mut self) -> bool {
        for part in [&mut self.tail, &mut self.vowel, &mut self.lead] {
            if let Some(c) = *part {
                *part = split(c).map(|(first, _)| first);
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whole(letters: &[char]) -> String {
        let (done, now) = compose(letters);
        done + &now
    }

    #[test]
    fn every_syllable_comes_back() {
        for c in '가'..='힣' {
            let text = c.to_string();
            assert_eq!(compose(&letters(&text)), (String::new(), text));
        }
    }

    #[test]
    fn letters_as_they_are_typed() {
        for (text, typed) in [
            ("안녕하세요", "ㅇㅏㄴㄴㅕㅇㅎㅏㅅㅔㅇㅛ"),
            ("값이", "ㄱㅏㅂㅅㅇㅣ"),
            ("닭", "ㄷㅏㄹㄱ"),
            ("읽어", "ㅇㅣㄹㄱㅇㅓ"),
            ("괜찮아", "ㄱㅗㅐㄴㅊㅏㄴㅎㅇㅏ"),
            ("ㅋㅋㅋ", "ㅋㅋㅋ"),
            ("ㅠㅠ", "ㅠㅠ"),
            ("까치", "ㄲㅏㅊㅣ"),
            ("의사", "ㅇㅡㅣㅅㅏ"),
            ("없다", "ㅇㅓㅂㅅㄷㅏ"),
            ("각시", "ㄱㅏㄱㅅㅣ"),
            ("a가 b?나", "aㄱㅏ b?ㄴㅏ"),
            ("aㅏ", "aㅏ"),
            ("漢字", "漢字"),
        ] {
            let typed: Vec<char> = typed.chars().collect();
            assert_eq!(letters(text), typed);
            assert_eq!(whole(&typed), text);
        }
        assert_eq!(whole(&[]), "");
    }

    #[test]
    fn the_next_letter_can_take_one_along() {
        let typed: Vec<char> = "ㄷㅏㄹㄱ".chars().collect();
        assert_eq!(compose(&typed), ("".into(), "닭".into()));
        let typed: Vec<char> = "ㄷㅏㄹㄱㅣ".chars().collect();
        assert_eq!(compose(&typed), ("달".into(), "기".into()));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn letter_by_letter_back() {
        let mut s = Syllable::default();
        for c in "ㄷㅏㄹㄱ".chars() {
            assert_eq!(s.add(c), "");
        }
        let mut seen = Vec::new();
        while s.back() {
            seen.push(s.text());
        }
        assert_eq!(seen, ["달", "다", "ㄷ", ""]);
    }
}
