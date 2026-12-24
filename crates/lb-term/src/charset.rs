//! National replacement character sets (NRCS): the UK set and the 7-bit sets a VT220 and later
//! use while DECNRCM (`CSI ? 42 h`) is on.
//!
//! alacritty knows two sets, ASCII and DEC line drawing. A slot (G0..G3) that holds one of the
//! sets here is ASCII for alacritty and is translated before the char is printed.
//!
//! The Hebrew, Greek, Turkish, Russian and SCS sets, DEC Supplemental, DEC Technical and the
//! 96-character sets are not here (docs/conformance.md).
//!
//! The web client (`lb-web`) includes this file with `#[path]`: keep it free of everything else in
//! this crate.

/// A national set designated into a slot. `None`: whatever alacritty has there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum National {
    #[default]
    None = 0,
    /// Works without DECNRCM: the VT100 had it.
    Uk,
    Dutch,
    Finnish,
    French,
    FrenchCanadian,
    German,
    Italian,
    Norwegian,
    Portuguese,
    Spanish,
    Swedish,
    Swiss,
}

/// The sets by number (exact snapshots), with the shortest designator of each.
pub const ALL: [(National, &str); 13] = [
    (National::None, "B"),
    (National::Uk, "A"),
    (National::Dutch, "4"),
    (National::Finnish, "C"),
    (National::French, "R"),
    (National::FrenchCanadian, "Q"),
    (National::German, "K"),
    (National::Italian, "Y"),
    (National::Norwegian, "E"),
    (National::Portuguese, "%6"),
    (National::Spanish, "Z"),
    (National::Swedish, "H"),
    (National::Swiss, "="),
];

/// Positions a national set may replace.
const FROM: [char; 12] = ['#', '@', '[', '\\', ']', '^', '_', '`', '{', '|', '}', '~'];

impl National {
    /// The set of `ESC ( Dscs`: `inter` is the intermediate after the slot's, if any.
    pub fn from_designator(inter: Option<u8>, last: u8) -> Option<National> {
        Some(match (inter, last) {
            (None, b'A') => National::Uk,
            (None, b'4') => National::Dutch,
            (None, b'C' | b'5') => National::Finnish,
            (None, b'R' | b'f') => National::French,
            (None, b'Q' | b'9') => National::FrenchCanadian,
            (None, b'K') => National::German,
            (None, b'Y') => National::Italian,
            (None, b'`' | b'E' | b'6') => National::Norwegian,
            (Some(b'%'), b'6') => National::Portuguese,
            (None, b'Z') => National::Spanish,
            (None, b'7' | b'H') => National::Swedish,
            (None, b'=') => National::Swiss,
            _ => return None,
        })
    }

    pub fn designator(self) -> &'static str {
        ALL[self as usize].1
    }

    pub fn from_number(n: u8) -> National {
        ALL.get(usize::from(n)).map_or(National::None, |s| s.0)
    }

    /// What the set puts in the place of each char of [`FROM`].
    fn table(self) -> &'static str {
        match self {
            National::None => "#@[\\]^_`{|}~",
            National::Uk => "£@[\\]^_`{|}~",
            National::Dutch => "£¾ĳ½|^_`¨ƒ¼´",
            National::Finnish => "#@ÄÖÅÜ_éäöåü",
            National::French => "£à°ç§^_`éùè¨",
            National::FrenchCanadian => "#àâçêî_ôéùèû",
            National::German => "#§ÄÖÜ^_`äöüß",
            National::Italian => "£§°çé^_ùàòèì",
            National::Norwegian => "#ÄÆØÅÜ_äæøåü",
            National::Portuguese => "#@ÃÇÕ^_`ãçõ~",
            National::Spanish => "£§¡Ñ¿^_`°ñç~",
            National::Swedish => "#ÉÄÖÅÜ_éäöåü",
            National::Swiss => "ùàéçêîèôäöüû",
        }
    }

    pub fn map(self, c: char) -> char {
        if self == National::None || c.is_ascii_alphanumeric() || !c.is_ascii() {
            return c;
        }
        FROM.iter()
            .position(|&f| f == c)
            .and_then(|i| self.table().chars().nth(i))
            .unwrap_or(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_complete_and_numbered() {
        for (i, (set, name)) in ALL.iter().enumerate() {
            assert_eq!(*set as usize, i);
            assert_eq!(set.table().chars().count(), FROM.len(), "{set:?}");
            assert_eq!(National::from_number(i as u8), *set);
            let b = name.as_bytes();
            let parsed = match b {
                [last] => National::from_designator(None, *last),
                [inter, last] => National::from_designator(Some(*inter), *last),
                _ => None,
            };
            assert_eq!(parsed.unwrap_or_default(), *set, "{name}");
            // Every replacement is one column wide.
            for c in set.table().chars() {
                let width = unicode_width::UnicodeWidthChar::width(c);
                assert_eq!(width, Some(1), "{set:?} {c}");
            }
        }
        assert_eq!(National::from_number(200), National::None);
        assert_eq!(National::German.map('A'), 'A');
        assert_eq!(National::German.map('é'), 'é');
        assert_eq!(National::German.map('~'), 'ß');
    }
}
