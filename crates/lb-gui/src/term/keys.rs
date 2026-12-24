//! winit key events → keybinding chords and lb_term key events.

use lb_term::input::{Key as TKey, KeyAction, Mods as TMods};
use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{Key, KeyLocation, ModifiersState, NamedKey, PhysicalKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

use crate::input::{Chord, layout};

/// What one key press looks like to the rest of the GUI.
pub struct Press {
    /// Written with the Latin letter on the key, whatever script is selected (input/layout.rs).
    pub chord: Option<Chord>,
    /// Alternate spellings (e.g. the produced symbol without shift).
    pub alts: Vec<Chord>,
    /// For the program in the pane: the layout's own character, with ctrl, alt or cmd the Latin one.
    pub key: Option<TKey>,
    pub mods: TMods,
    pub action: KeyAction,
    /// Text the key produces (with all modifiers applied by the layout).
    pub text: Option<String>,
    /// The Latin character of the key without shift (for chords, and kitty's base layout key).
    pub base: Option<char>,
    /// The key's character with shift, while shift is held.
    pub shifted: Option<char>,
    /// The Latin character it types, shift applied: for where letters are commands.
    pub letter: Option<char>,
    /// The ui::Key for the chrome.
    pub ui: Option<crate::ui::Key>,
}

/// A key event as the window system reports it.
pub struct Raw<'a> {
    pub action: KeyAction,
    /// The key with shift and alt applied by the layout.
    pub logical: &'a Key,
    /// Where it is on the keyboard.
    pub physical: PhysicalKey,
    pub location: KeyLocation,
    /// The key without any modifier.
    pub base: &'a Key,
    pub text: Option<&'a str>,
    /// What it gives with every modifier that is held.
    pub all: Option<&'a str>,
    pub mods: ModifiersState,
}

fn named(n: &NamedKey, loc: KeyLocation) -> Option<(TKey, &'static str)> {
    let numpad = loc == KeyLocation::Numpad;
    Some(match n {
        NamedKey::Enter if numpad => (TKey::KeypadEnter, "enter"),
        NamedKey::Enter => (TKey::Enter, "enter"),
        NamedKey::Tab => (TKey::Tab, "tab"),
        NamedKey::Backspace => (TKey::Backspace, "backspace"),
        NamedKey::Escape => (TKey::Escape, "escape"),
        NamedKey::Space => (TKey::Space, "space"),
        NamedKey::ArrowUp => (TKey::Up, "up"),
        NamedKey::ArrowDown => (TKey::Down, "down"),
        NamedKey::ArrowLeft => (TKey::Left, "left"),
        NamedKey::ArrowRight => (TKey::Right, "right"),
        NamedKey::Home => (TKey::Home, "home"),
        NamedKey::End => (TKey::End, "end"),
        NamedKey::PageUp => (TKey::PageUp, "pageup"),
        NamedKey::PageDown => (TKey::PageDown, "pagedown"),
        NamedKey::Insert => (TKey::Insert, "insert"),
        NamedKey::Delete => (TKey::Delete, "delete"),
        NamedKey::CapsLock => (TKey::CapsLock, "capslock"),
        NamedKey::ScrollLock => (TKey::ScrollLock, "scrolllock"),
        NamedKey::NumLock => (TKey::NumLock, "numlock"),
        NamedKey::PrintScreen => (TKey::PrintScreen, "printscreen"),
        NamedKey::Pause => (TKey::Pause, "pause"),
        NamedKey::ContextMenu => (TKey::Menu, "menu"),
        NamedKey::Shift if loc == KeyLocation::Right => (TKey::RightShift, "shift"),
        NamedKey::Shift => (TKey::LeftShift, "shift"),
        NamedKey::Control if loc == KeyLocation::Right => (TKey::RightControl, "control"),
        NamedKey::Control => (TKey::LeftControl, "control"),
        NamedKey::Alt if loc == KeyLocation::Right => (TKey::RightAlt, "alt"),
        NamedKey::Alt => (TKey::LeftAlt, "alt"),
        NamedKey::Super | NamedKey::Meta if loc == KeyLocation::Right => {
            (TKey::RightSuper, "super")
        }
        NamedKey::Super | NamedKey::Meta => (TKey::LeftSuper, "super"),
        NamedKey::F1 => (TKey::F(1), "f1"),
        NamedKey::F2 => (TKey::F(2), "f2"),
        NamedKey::F3 => (TKey::F(3), "f3"),
        NamedKey::F4 => (TKey::F(4), "f4"),
        NamedKey::F5 => (TKey::F(5), "f5"),
        NamedKey::F6 => (TKey::F(6), "f6"),
        NamedKey::F7 => (TKey::F(7), "f7"),
        NamedKey::F8 => (TKey::F(8), "f8"),
        NamedKey::F9 => (TKey::F(9), "f9"),
        NamedKey::F10 => (TKey::F(10), "f10"),
        NamedKey::F11 => (TKey::F(11), "f11"),
        NamedKey::F12 => (TKey::F(12), "f12"),
        NamedKey::F13 => (TKey::F(13), "f13"),
        NamedKey::F14 => (TKey::F(14), "f14"),
        NamedKey::F15 => (TKey::F(15), "f15"),
        NamedKey::F16 => (TKey::F(16), "f16"),
        NamedKey::F17 => (TKey::F(17), "f17"),
        NamedKey::F18 => (TKey::F(18), "f18"),
        NamedKey::F19 => (TKey::F(19), "f19"),
        NamedKey::F20 => (TKey::F(20), "f20"),
        _ => return None,
    })
}

fn ui_key(k: &TKey) -> Option<crate::ui::Key> {
    use crate::ui::Key as U;
    Some(match k {
        TKey::Enter | TKey::KeypadEnter => U::Enter,
        TKey::Escape => U::Escape,
        TKey::Tab => U::Tab,
        TKey::Backspace => U::Backspace,
        TKey::Delete => U::Delete,
        TKey::Up => U::Up,
        TKey::Down => U::Down,
        TKey::Left => U::Left,
        TKey::Right => U::Right,
        TKey::Home => U::Home,
        TKey::End => U::End,
        TKey::PageUp => U::PageUp,
        TKey::PageDown => U::PageDown,
        _ => return None,
    })
}

pub fn mods_of(m: ModifiersState) -> TMods {
    TMods {
        shift: m.shift_key(),
        alt: m.alt_key(),
        ctrl: m.control_key(),
        super_: m.super_key(),
        caps_lock: false,
        num_lock: false,
    }
}

/// The parts of a winit key event. `base` is its `key_without_modifiers()`.
pub fn raw<'a>(ev: &'a KeyEvent, base: &'a Key, mods: ModifiersState) -> Raw<'a> {
    Raw {
        action: match (ev.state, ev.repeat) {
            (ElementState::Released, _) => KeyAction::Release,
            (ElementState::Pressed, true) => KeyAction::Repeat,
            (ElementState::Pressed, false) => KeyAction::Press,
        },
        logical: &ev.logical_key,
        physical: ev.physical_key,
        location: ev.location,
        base,
        text: ev.text.as_deref(),
        all: ev.text_with_all_modifiers(),
        mods,
    }
}

/// What the key gives with shift, which is held. With alt a layout can have composed something else, which
/// says nothing about shift, and a dead key says nothing at all.
fn with_shift(c: char, raw: &Raw) -> char {
    match produced(raw.logical) {
        Some(p) if p != c && !layout::foreign(p) && !raw.mods.alt_key() => p,
        _ if c.is_alphabetic() => c.to_uppercase().next().unwrap_or(c),
        _ => layout::us(raw.physical)
            .filter(|(l, _)| *l == c)
            .map_or(c, |(_, up)| up),
    }
}

/// The character of a key that has one.
fn produced(k: &Key) -> Option<char> {
    match k {
        Key::Character(s) => s.chars().next(),
        _ => None,
    }
}

/// Translate a key event. It comes in parts because a winit event cannot be made by hand.
pub fn press(raw: &Raw) -> Press {
    let m = raw.mods;
    let mut p = Press {
        chord: None,
        alts: Vec::new(),
        key: None,
        mods: mods_of(m),
        action: raw.action,
        text: raw.text.map(str::to_string),
        base: None,
        shifted: None,
        letter: None,
        ui: None,
    };
    let chord = |key: &str| Chord {
        cmd: m.super_key(),
        ctrl: m.control_key(),
        alt: m.alt_key(),
        shift: m.shift_key(),
        key: key.to_string(),
    };
    let c = match raw.base {
        Key::Named(n) => {
            if let Some((k, name)) = named(n, raw.location) {
                p.key = Some(k);
                p.ui = ui_key(&k);
                p.chord = Some(chord(name));
                p.letter = (*n == NamedKey::Space).then_some(' ');
            }
            return p;
        }
        Key::Character(s) => s.chars().next(),
        // An accent waits for its letter. As a part of a chord it is a key like any other.
        Key::Dead(c) => *c,
        Key::Unidentified(_) => None,
    };
    let Some(c) = c.map(|c| c.to_lowercase().next().unwrap_or(c)) else {
        return p;
    };
    let made = produced(raw.logical);
    let latin = layout::latin(c, raw.physical, raw.all, m);
    let base = latin.map_or(c, |(l, _)| l);
    let upper = match latin {
        Some((_, up)) => up,
        None if m.shift_key() => with_shift(c, raw),
        None => c,
    };
    // Layouts have no ctrl+ㅊ: with a modifier they give the Latin letter themselves.
    let modified = m.control_key() || m.alt_key() || m.super_key();
    let to_program = if modified { base } else { c };
    if !matches!(raw.base, Key::Dead(_)) {
        let numpad = raw.location == KeyLocation::Numpad;
        p.key = Some(if numpad && (c.is_ascii_digit() || ".+-*/=,".contains(c)) {
            TKey::Keypad(c)
        } else {
            TKey::Char(to_program)
        });
    }
    p.base = Some(base);
    p.chord = Some(chord(&base.to_string()));
    // A symbol with AltGr is what the layout makes, and no modifier is held.
    let symbol = made.filter(|x| x.is_ascii_punctuation() && !modified && latin.is_none());
    p.letter = Some(if m.shift_key() {
        upper
    } else {
        symbol.unwrap_or(base)
    });
    if m.shift_key() {
        let up = if modified || latin.is_none() {
            Some(upper)
        } else {
            made
        };
        p.shifted = up.filter(|up| *up != to_program);
        // The symbol it makes, for "cmd++" style bindings.
        if upper != base && !upper.is_alphabetic() {
            p.alts.push(Chord {
                shift: false,
                ..chord(&upper.to_string())
            });
        }
    }
    // The same with AltGr, or with alt on a Mac: on a German keyboard `[` is alt+5.
    if let Some(made) = made.filter(|x| *x != c && *x != upper)
        && made.is_ascii_graphic()
        && !made.is_ascii_alphabetic()
    {
        let symbol = Chord {
            shift: false,
            ..chord(&made.to_string())
        };
        if m.alt_key() {
            p.alts.push(Chord {
                alt: false,
                ..symbol.clone()
            });
        }
        p.alts.push(symbol);
    }
    if m.super_key() || m.control_key() {
        p.ui = Some(crate::ui::Key::Char(base));
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::keyboard::KeyCode;

    const SHIFT: ModifiersState = ModifiersState::SHIFT;
    const CTRL: ModifiersState = ModifiersState::CONTROL;
    const ALT: ModifiersState = ModifiersState::ALT;
    const CMD: ModifiersState = ModifiersState::SUPER;

    /// A key of a layout: where it is, what it gives alone, and with the modifiers.
    fn at(code: KeyCode, base: &str, made: &str, m: ModifiersState) -> Press {
        press(&Raw {
            action: KeyAction::Press,
            logical: &Key::Character(made.into()),
            physical: PhysicalKey::Code(code),
            location: KeyLocation::Standard,
            base: &Key::Character(base.into()),
            text: Some(made),
            all: None,
            mods: m,
        })
    }

    fn chords(p: &Press) -> Vec<String> {
        let first = p.chord.iter();
        first
            .chain(&p.alts)
            .map(crate::input::chord_string)
            .collect()
    }

    #[test]
    fn named_keys() {
        assert_eq!(
            named(&NamedKey::Enter, KeyLocation::Standard).map(|x| x.1),
            Some("enter")
        );
        assert_eq!(
            named(&NamedKey::Enter, KeyLocation::Numpad).map(|x| x.0),
            Some(TKey::KeypadEnter)
        );
        assert_eq!(
            named(&NamedKey::F5, KeyLocation::Standard).map(|x| x.0),
            Some(TKey::F(5))
        );
        assert!(ui_key(&TKey::Escape).is_some());
    }

    #[test]
    fn mods() {
        let m = mods_of(ModifiersState::SHIFT | ModifiersState::SUPER);
        assert!(m.shift && m.super_ && !m.ctrl);
    }

    #[test]
    fn chords_have_the_latin_letter() {
        let none = ModifiersState::empty();
        for (code, base, made, m, want, letter) in [
            (KeyCode::KeyC, "ㅊ", "ㅊ", none, "c", 'c'),
            (KeyCode::KeyC, "ㅊ", "ㅊ", CMD | SHIFT, "shift+cmd+c", 'C'),
            (KeyCode::KeyR, "ㄱ", "ㄲ", SHIFT, "shift+r", 'R'),
            (KeyCode::KeyC, "с", "с", CTRL, "ctrl+c", 'c'),
            (KeyCode::KeyC, "c", "c", CTRL, "ctrl+c", 'c'),
            (KeyCode::KeyC, "c", "C", SHIFT, "shift+c", 'C'),
            (KeyCode::Semicolon, "ö", "ö", CTRL, "ctrl+ö", 'ö'),
        ] {
            let p = at(code, base, made, m);
            assert_eq!(chords(&p)[0], want, "{made}");
            assert_eq!(p.letter, Some(letter), "{made}");
        }
    }

    #[test]
    fn a_program_gets_what_the_layout_types_and_latin_chords() {
        let p = at(KeyCode::KeyC, "ㅊ", "ㅊ", ModifiersState::empty());
        // Typed: the letter of the layout. kitty's base layout key says where it is.
        assert_eq!((p.key, p.base), (Some(TKey::Char('ㅊ')), Some('c')));
        let p = at(KeyCode::KeyR, "ㄱ", "ㄲ", SHIFT);
        assert_eq!((p.key, p.shifted), (Some(TKey::Char('ㄱ')), Some('ㄲ')));
        for m in [CTRL, ALT, CMD] {
            let p = at(KeyCode::KeyC, "ㅊ", "ㅊ", m);
            assert_eq!((p.key, p.shifted), (Some(TKey::Char('c')), None));
            let p = at(KeyCode::KeyC, "ㅊ", "ㅊ", m | SHIFT);
            assert_eq!((p.key, p.shifted), (Some(TKey::Char('c')), Some('C')));
        }
    }

    #[test]
    fn a_symbol_can_be_written_in_two_ways() {
        // US, 3-set Hangul (jamo on the digits), German with shift, alt and AltGr, a dead key.
        for (code, base, made, m, want) in [
            (KeyCode::Digit5, "5", "%", SHIFT, vec!["shift+5", "%"]),
            (KeyCode::Digit5, "ᆯ", "ᆮ", SHIFT, vec!["shift+5", "%"]),
            (KeyCode::Digit2, "2", "\"", SHIFT, vec!["shift+2", "\""]),
            (KeyCode::Digit5, "5", "[", ALT, vec!["alt+5", "[", "alt+["]),
            (
                KeyCode::Digit7,
                "7",
                "\\",
                ALT | SHIFT,
                vec!["alt+shift+7", "alt+&", "\\", "alt+\\"],
            ),
            (
                KeyCode::Digit8,
                "8",
                "[",
                ModifiersState::empty(),
                vec!["8", "["],
            ),
            (KeyCode::KeyB, "b", "∫", ALT, vec!["alt+b"]),
            (
                KeyCode::Equal,
                "=",
                "+",
                CMD | SHIFT,
                vec!["shift+cmd+=", "cmd++"],
            ),
        ] {
            assert_eq!(chords(&at(code, base, made, m)), want, "{made}");
        }
        let quote = |base: &Key| {
            chords(&press(&Raw {
                action: KeyAction::Press,
                logical: &Key::Dead(Some('\'')),
                physical: PhysicalKey::Code(KeyCode::Quote),
                location: KeyLocation::Standard,
                base,
                text: None,
                all: None,
                mods: SHIFT,
            }))
        };
        assert_eq!(quote(&Key::Character("'".into())), ["shift+'", "\""]);
        assert_eq!(quote(&Key::Dead(Some('\''))), ["shift+'", "\""]);
    }

    #[test]
    fn altgr_types_symbols() {
        // German: `[` is AltGr+8, and winit reports no modifier for it.
        let p = at(KeyCode::Digit8, "8", "[", ModifiersState::empty());
        assert_eq!(p.letter, Some('['));
        // Caps lock is not shift: `j` goes on moving down.
        let p = at(KeyCode::KeyJ, "j", "J", ModifiersState::empty());
        assert_eq!(p.letter, Some('j'));
    }

    #[test]
    fn alt_does_not_hide_what_shift_makes() {
        // macOS composes with alt: "≥" for alt+shift+period, "ı" for alt+shift+b.
        let p = at(KeyCode::Period, ".", "˘", ALT | SHIFT);
        assert_eq!((p.letter, p.shifted), (Some('>'), Some('>')));
        let p = at(KeyCode::KeyB, "b", "ı", ALT | SHIFT);
        assert_eq!((p.letter, p.shifted), (Some('B'), Some('B')));
    }
}
