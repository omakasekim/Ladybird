//! The Latin character on a key, whatever script is selected.
//!
//! With a Hangul, Cyrillic, Greek or Hebrew layout the key right of `s` gives `ㅇ` or `в`, and nobody
//! writes shortcuts in those. macOS takes the Latin letter for a shortcut in the menu bar; here the
//! same holds for every chord, for each key of a sequence, and where single letters are commands (copy
//! mode, labels, the review). What is typed stays what the layout says.

use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};

/// What a key gives on a US keyboard, without and with shift.
pub fn us(key: PhysicalKey) -> Option<(char, char)> {
    let PhysicalKey::Code(code) = key else {
        return None;
    };
    Some(match code {
        KeyCode::KeyA => ('a', 'A'),
        KeyCode::KeyB => ('b', 'B'),
        KeyCode::KeyC => ('c', 'C'),
        KeyCode::KeyD => ('d', 'D'),
        KeyCode::KeyE => ('e', 'E'),
        KeyCode::KeyF => ('f', 'F'),
        KeyCode::KeyG => ('g', 'G'),
        KeyCode::KeyH => ('h', 'H'),
        KeyCode::KeyI => ('i', 'I'),
        KeyCode::KeyJ => ('j', 'J'),
        KeyCode::KeyK => ('k', 'K'),
        KeyCode::KeyL => ('l', 'L'),
        KeyCode::KeyM => ('m', 'M'),
        KeyCode::KeyN => ('n', 'N'),
        KeyCode::KeyO => ('o', 'O'),
        KeyCode::KeyP => ('p', 'P'),
        KeyCode::KeyQ => ('q', 'Q'),
        KeyCode::KeyR => ('r', 'R'),
        KeyCode::KeyS => ('s', 'S'),
        KeyCode::KeyT => ('t', 'T'),
        KeyCode::KeyU => ('u', 'U'),
        KeyCode::KeyV => ('v', 'V'),
        KeyCode::KeyW => ('w', 'W'),
        KeyCode::KeyX => ('x', 'X'),
        KeyCode::KeyY => ('y', 'Y'),
        KeyCode::KeyZ => ('z', 'Z'),
        KeyCode::Digit1 => ('1', '!'),
        KeyCode::Digit2 => ('2', '@'),
        KeyCode::Digit3 => ('3', '#'),
        KeyCode::Digit4 => ('4', '$'),
        KeyCode::Digit5 => ('5', '%'),
        KeyCode::Digit6 => ('6', '^'),
        KeyCode::Digit7 => ('7', '&'),
        KeyCode::Digit8 => ('8', '*'),
        KeyCode::Digit9 => ('9', '('),
        KeyCode::Digit0 => ('0', ')'),
        KeyCode::Backquote => ('`', '~'),
        KeyCode::Minus => ('-', '_'),
        KeyCode::Equal => ('=', '+'),
        KeyCode::BracketLeft => ('[', '{'),
        KeyCode::BracketRight => (']', '}'),
        KeyCode::Backslash => ('\\', '|'),
        KeyCode::Semicolon => (';', ':'),
        KeyCode::Quote => ('\'', '"'),
        KeyCode::Comma => (',', '<'),
        KeyCode::Period => ('.', '>'),
        KeyCode::Slash => ('/', '?'),
        _ => return None,
    })
}

/// A character no shortcut is written with: the letters and digits of another script. The Korean
/// layout has `₩` on the key of the backquote.
pub fn foreign(c: char) -> bool {
    match u32::from(c) {
        // Latin with everything added to it, and the marks and symbols Latin layouts have.
        0..0x250 | 0x1e00..0x1f00 => false,
        0x2000..0x2c00 => c == '₩',
        _ => true,
    }
}

/// A letter of the usual (2-set) Hangul layout to the key it is on. The doubled ones are typed with
/// shift.
fn jamo(c: char) -> Option<char> {
    const MAP: [(char, char); 33] = [
        ('ㅂ', 'q'),
        ('ㅈ', 'w'),
        ('ㄷ', 'e'),
        ('ㄱ', 'r'),
        ('ㅅ', 't'),
        ('ㅛ', 'y'),
        ('ㅕ', 'u'),
        ('ㅑ', 'i'),
        ('ㅐ', 'o'),
        ('ㅔ', 'p'),
        ('ㅁ', 'a'),
        ('ㄴ', 's'),
        ('ㅇ', 'd'),
        ('ㄹ', 'f'),
        ('ㅎ', 'g'),
        ('ㅗ', 'h'),
        ('ㅓ', 'j'),
        ('ㅏ', 'k'),
        ('ㅣ', 'l'),
        ('ㅋ', 'z'),
        ('ㅌ', 'x'),
        ('ㅊ', 'c'),
        ('ㅍ', 'v'),
        ('ㅠ', 'b'),
        ('ㅜ', 'n'),
        ('ㅡ', 'm'),
        ('ㅃ', 'q'),
        ('ㅉ', 'w'),
        ('ㄸ', 'e'),
        ('ㄲ', 'r'),
        ('ㅆ', 't'),
        ('ㅒ', 'o'),
        ('ㅖ', 'p'),
    ];
    MAP.iter().find(|(h, _)| *h == c).map(|(_, l)| *l)
}

/// A key that is only held while others are pressed, or that switches something.
pub fn is_modifier(key: PhysicalKey) -> bool {
    use KeyCode::*;
    matches!(
        key,
        PhysicalKey::Code(
            ShiftLeft
                | ShiftRight
                | ControlLeft
                | ControlRight
                | AltLeft
                | AltRight
                | SuperLeft
                | SuperRight
                | CapsLock
                | NumLock
                | ScrollLock
        )
    )
}

/// Does this key write `c`, in the usual Hangul layout or on a US keyboard?
pub fn writes(key: PhysicalKey, c: char) -> bool {
    us(key).is_some_and(|(l, _)| jamo(c) == Some(l) || c.to_ascii_lowercase() == l)
}

/// A Hangul letter or syllable, as a layout gives it or an input method composes it.
pub fn hangul(c: char) -> bool {
    matches!(u32::from(c),
        0x1100..0x1200 | 0x3130..0x3190 | 0xa960..0xa980 | 0xac00..0xd800)
}

/// `c` with shift on a US keyboard.
#[cfg(test)]
pub fn us_shift(c: char) -> char {
    const FROM: &str = "`1234567890-=[]\\;',./";
    const TO: &str = "~!@#$%^&*()_+{}|:\"<>?";
    match FROM.find(c) {
        Some(i) => char::from(TO.as_bytes()[i]),
        None => c.to_ascii_uppercase(),
    }
}

/// The Latin character of a key without and with shift, when the layout has another script there
/// (`c`). None: `c` is good as it is, or nobody can tell.
///
/// `all` is what the key gives with the modifiers that are held. For cmd and ctrl a layout knows the
/// letter itself, and not every one means that of a US keyboard.
pub fn latin(
    c: char,
    key: PhysicalKey,
    all: Option<&str>,
    m: ModifiersState,
) -> Option<(char, char)> {
    if !foreign(c) {
        return None;
    }
    let mut own = all.unwrap_or_default().chars();
    let own = match (own.next(), own.next()) {
        (Some(a @ '\x01'..='\x1a'), None) if m.control_key() => {
            Some(char::from(a as u8 - 1 + b'a'))
        }
        (Some(a), None) if m.super_key() && a.is_ascii_alphabetic() => Some(a.to_ascii_lowercase()),
        _ => None,
    };
    if let Some(l) = own {
        return Some((l, l.to_ascii_uppercase()));
    }
    us(key).or_else(|| jamo(c).map(|l| (l, l.to_ascii_uppercase())))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: ModifiersState = ModifiersState::empty();

    fn at(code: KeyCode) -> PhysicalKey {
        PhysicalKey::Code(code)
    }

    #[test]
    fn latin_layouts_keep_their_letters() {
        // German, Polish, Vietnamese, French, a typographic quote, the euro sign.
        for c in ['a', '5', 'ö', 'ł', 'ơ', 'ế', 'é', '’', '€', '§'] {
            assert!(!foreign(c), "{c}");
            assert_eq!(latin(c, at(KeyCode::KeyQ), None, NONE), None, "{c}");
        }
    }

    #[test]
    fn other_scripts_give_the_letter_on_the_key() {
        for (c, code, want) in [
            ('ㅊ', KeyCode::KeyC, ('c', 'C')),
            // The letters of the 3-set layouts, also on the row of the digits.
            ('ᆯ', KeyCode::Digit5, ('5', '%')),
            ('с', KeyCode::KeyC, ('c', 'C')),
            ('ж', KeyCode::Semicolon, (';', ':')),
            ('ψ', KeyCode::KeyC, ('c', 'C')),
            ('ב', KeyCode::KeyC, ('c', 'C')),
            ('١', KeyCode::Digit1, ('1', '!')),
            ('₩', KeyCode::Backquote, ('`', '~')),
            ('ａ', KeyCode::KeyA, ('a', 'A')),
        ] {
            assert_eq!(latin(c, at(code), None, NONE), Some(want), "{c}");
        }
    }

    #[test]
    fn the_layout_knows_its_own_shortcuts() {
        // An Arabic layout made for French keyboards: the key of a US q is an a.
        let q = at(KeyCode::KeyQ);
        let with = |all, m| latin('ض', q, Some(all), m).unwrap().0;
        assert_eq!(with("a", ModifiersState::SUPER), 'a');
        assert_eq!(with("A", ModifiersState::SUPER), 'a');
        assert_eq!(with("\x01", ModifiersState::CONTROL), 'a');
        // Nothing of use there: the letter of a US keyboard.
        assert_eq!(with("ض", NONE), 'q');
        assert_eq!(with("ض", ModifiersState::SUPER), 'q');
    }

    #[test]
    fn a_key_without_a_place_is_known_by_its_jamo() {
        let nowhere = PhysicalKey::Unidentified(winit::keyboard::NativeKeyCode::Unidentified);
        assert_eq!(latin('ㅁ', nowhere, None, NONE), Some(('a', 'A')));
        assert_eq!(latin('ㅃ', nowhere, None, NONE), Some(('q', 'Q')));
        assert_eq!(latin('한', nowhere, None, NONE), None);
        assert_eq!(latin('ж', nowhere, None, NONE), None);
    }

    /// What the configuration takes in a chord is what a key can be here.
    #[test]
    fn the_configuration_agrees() {
        for c in (0x21..0x3000)
            .chain(0xac00..0xac10)
            .filter_map(char::from_u32)
        {
            // Blanks, marks that hide, and upper case, which stands for the letter.
            if c.is_control() || c.is_whitespace() || (0x80..0xa1).contains(&u32::from(c)) {
                continue;
            }
            if (0x2000..0x2010).contains(&u32::from(c)) || c.to_lowercase().ne([c]) {
                continue;
            }
            let ok = lb_config::keys::normalize(&c.to_string()).is_ok();
            assert_eq!(ok, !foreign(c), "{c:?}");
        }
    }

    #[test]
    fn the_tables_agree() {
        for code in [KeyCode::KeyA, KeyCode::Digit7, KeyCode::Quote] {
            let (a, b) = us(at(code)).unwrap();
            assert_eq!(us_shift(a), b);
        }
        assert!(hangul('ㄱ') && hangul('한') && hangul('ᆯ') && !hangul('漢') && !hangul('a'));
    }
}
