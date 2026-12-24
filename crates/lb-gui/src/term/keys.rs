//! winit key events → keybinding chords and lb_term key events.

use lb_term::input::{Key as TKey, KeyAction, Mods as TMods};
use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{Key, KeyLocation, ModifiersState, NamedKey};

use crate::input::Chord;

/// What one key press looks like to the rest of the GUI.
pub struct Press {
    pub chord: Option<Chord>,
    /// Alternate spellings (e.g. the produced symbol without shift).
    pub alts: Vec<Chord>,
    pub key: Option<TKey>,
    pub mods: TMods,
    pub action: KeyAction,
    /// Text the key produces (with all modifiers applied by the layout).
    #[allow(dead_code)] // kept for kitty's associated-text mode
    pub text: Option<String>,
    /// Unshifted base character of the key (for chords and kitty).
    pub base: Option<char>,
    pub shifted: Option<char>,
    /// The ui::Key for the chrome.
    pub ui: Option<crate::ui::Key>,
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

/// Translate a winit key event. `base` is the key without modifiers (platform supplement).
pub fn translate(
    ev: &KeyEvent,
    base_key: &Key,
    text_all: Option<&str>,
    m: ModifiersState,
) -> Press {
    let action = match (ev.state, ev.repeat) {
        (ElementState::Released, _) => KeyAction::Release,
        (ElementState::Pressed, true) => KeyAction::Repeat,
        (ElementState::Pressed, false) => KeyAction::Press,
    };
    let text = text_all.or(ev.text.as_deref());
    press(action, &ev.logical_key, ev.location, base_key, text, m)
}

/// The same from its parts (a winit event cannot be made by hand).
pub fn press(
    action: KeyAction,
    logical_key: &Key,
    location: KeyLocation,
    base_key: &Key,
    text: Option<&str>,
    m: ModifiersState,
) -> Press {
    let mods = mods_of(m);
    let mut p = Press {
        chord: None,
        alts: Vec::new(),
        key: None,
        mods,
        action,
        text: text.map(str::to_string),
        base: None,
        shifted: None,
        ui: None,
    };
    let chord = |key: &str| Chord {
        cmd: m.super_key(),
        ctrl: m.control_key(),
        alt: m.alt_key(),
        shift: m.shift_key(),
        key: key.to_string(),
    };
    match base_key {
        Key::Named(n) => {
            if let Some((k, name)) = named(n, location) {
                p.key = Some(k);
                p.ui = ui_key(&k);
                p.chord = Some(chord(name));
            }
        }
        Key::Character(s) => {
            let mut chars = s.chars();
            let c = chars.next().map(|c| c.to_lowercase().next().unwrap_or(c));
            if let Some(c) = c {
                if location == KeyLocation::Numpad && (c.is_ascii_digit() || ".+-*/=,".contains(c))
                {
                    p.key = Some(TKey::Keypad(c));
                } else {
                    p.key = Some(TKey::Char(c));
                }
                p.base = Some(c);
                p.chord = Some(chord(&c.to_string()));
                // What the key produces with shift (logical key), for "cmd++" style bindings.
                if let Key::Character(l) = logical_key
                    && let Some(lc) = l.chars().next()
                    && lc != c
                {
                    if m.shift_key() {
                        p.shifted = Some(lc);
                    }
                    if !lc.is_alphabetic() {
                        let mut alt = chord(&lc.to_string());
                        alt.shift = false;
                        p.alts.push(alt);
                    }
                }
                p.ui = if m.super_key() || m.control_key() {
                    Some(crate::ui::Key::Char(c))
                } else {
                    None
                };
            }
        }
        _ => {}
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
