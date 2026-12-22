//! Input encoding: keys (legacy xterm, modifyOtherKeys, kitty keyboard protocol), mouse (SGR and
//! X10), focus and paste. All encoders append to a caller-owned buffer (no allocation once it has
//! grown) and take the pane's current [`Modes`].

use crate::Modes;

/// Modifier state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Mods {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
    /// Cmd on macOS, Super/Win elsewhere.
    pub super_: bool,
    pub caps_lock: bool,
    pub num_lock: bool,
}

impl Mods {
    pub const NONE: Mods = Mods {
        shift: false,
        alt: false,
        ctrl: false,
        super_: false,
        caps_lock: false,
        num_lock: false,
    };

    /// Kitty / xterm modifier parameter: 1 + bits (shift 1, alt 2, ctrl 4, super 8, caps 64, num 128).
    pub fn param(&self) -> u32 {
        1 + u32::from(self.shift)
            + 2 * u32::from(self.alt)
            + 4 * u32::from(self.ctrl)
            + 8 * u32::from(self.super_)
            + 64 * u32::from(self.caps_lock)
            + 128 * u32::from(self.num_lock)
    }

    pub fn any(&self) -> bool {
        self.shift || self.alt || self.ctrl || self.super_
    }
}

/// A key, independent of the windowing toolkit (the GUI maps winit keys to this).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// A text key, as the *unshifted* character of the key on the current layout (e.g. `a`, `1`, `/`).
    Char(char),
    Enter,
    Tab,
    Backspace,
    Escape,
    Space,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    /// F1..=F35.
    F(u8),
    /// Keypad keys: digits 0-9, and `.` `/` `*` `-` `+` `=` `,` as chars; Enter separate.
    Keypad(char),
    KeypadEnter,
    CapsLock,
    ScrollLock,
    NumLock,
    PrintScreen,
    Pause,
    Menu,
    /// Modifier keys themselves (only reported with kitty "all keys as escapes").
    LeftShift,
    LeftControl,
    LeftAlt,
    LeftSuper,
    RightShift,
    RightControl,
    RightAlt,
    RightSuper,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum KeyAction {
    #[default]
    Press,
    Repeat,
    Release,
}

/// One key event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent<'a> {
    pub key: Key,
    pub mods: Mods,
    pub action: KeyAction,
    /// Text the key produces with the current modifiers and layout (e.g. `A` for shift+a,
    /// `é` from a dead key). `None` for keys that produce no text.
    pub text: Option<&'a str>,
    /// Shifted form of the key, for kitty "report alternate keys" (e.g. `A` for `a`).
    pub shifted: Option<char>,
    /// The key in the standard US layout, for kitty "report alternate keys" (base layout key).
    pub base_layout: Option<char>,
}

impl<'a> KeyEvent<'a> {
    pub fn new(key: Key, mods: Mods, text: Option<&'a str>) -> Self {
        KeyEvent {
            key,
            mods,
            action: KeyAction::Press,
            text,
            shifted: None,
            base_layout: None,
        }
    }
}

/// Encode a key event for the program in the pane. Returns false when nothing should be sent
/// (e.g. a key release when the program did not ask for release events).
pub fn encode_key(ev: &KeyEvent<'_>, modes: &Modes, out: &mut Vec<u8>) -> bool {
    if modes.kitty_flags != 0 {
        return encode_kitty(ev, modes, out);
    }
    // Without the kitty protocol: no releases, no lone modifier/lock keys, and cmd shortcuts
    // belong to the GUI.
    if ev.action == KeyAction::Release || ev.mods.super_ || is_modifier_or_lock(ev.key) {
        return false;
    }
    if modes.modify_other_keys != 0 && encode_modify_other_keys(ev, modes, out) {
        return true;
    }
    encode_legacy(ev, modes, out)
}

const ESC: u8 = 0x1b;
const CSI: &[u8] = b"\x1b[";
const SS3: &[u8] = b"\x1bO";

// Kitty private-use key codes.
const KITTY_CAPS_LOCK: u32 = 57358;
const KITTY_SCROLL_LOCK: u32 = 57359;
const KITTY_NUM_LOCK: u32 = 57360;
const KITTY_PRINT_SCREEN: u32 = 57361;
const KITTY_PAUSE: u32 = 57362;
const KITTY_MENU: u32 = 57363;
const KITTY_F13: u32 = 57376;
const KITTY_KP_0: u32 = 57399;
const KITTY_KP_ENTER: u32 = 57414;
const KITTY_LEFT_SHIFT: u32 = 57441;

fn push_num(out: &mut Vec<u8>, mut n: u32) {
    let mut buf = [0u8; 10];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    out.extend_from_slice(&buf[i..]);
}

fn push_char(out: &mut Vec<u8>, c: char) {
    let mut b = [0u8; 4];
    out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
}

fn is_modifier_key(key: Key) -> bool {
    matches!(
        key,
        Key::LeftShift
            | Key::LeftControl
            | Key::LeftAlt
            | Key::LeftSuper
            | Key::RightShift
            | Key::RightControl
            | Key::RightAlt
            | Key::RightSuper
    )
}

fn is_modifier_or_lock(key: Key) -> bool {
    is_modifier_key(key) || matches!(key, Key::CapsLock | Key::NumLock | Key::ScrollLock)
}

/// xterm modifier parameter (shift, alt, ctrl only; locks and super are not part of it).
fn legacy_param(m: Mods) -> u32 {
    1 + u32::from(m.shift) + 2 * u32::from(m.alt) + 4 * u32::from(m.ctrl)
}

/// The single char of `s`, if it is exactly one char.
fn single_char(s: Option<&str>) -> Option<char> {
    let mut it = s?.chars();
    let c = it.next()?;
    if it.next().is_some() { None } else { Some(c) }
}

fn is_control(c: char) -> bool {
    (c as u32) < 0x20 || c == '\x7f'
}

/// The character a char key produces with shift held.
fn shifted_char(ev: &KeyEvent<'_>, c: char) -> char {
    if let Some(s) = ev.shifted {
        return s;
    }
    match single_char(ev.text) {
        Some(t) if !is_control(t) => t,
        _ => c.to_ascii_uppercase(),
    }
}

/// Push the text a key produces: `ev.text` when it has some, else the key char (shifted when
/// shift is held).
fn push_text(ev: &KeyEvent<'_>, c: char, out: &mut Vec<u8>) {
    match ev.text {
        Some(t) if !t.is_empty() => out.extend_from_slice(t.as_bytes()),
        _ => push_char(
            out,
            if ev.mods.shift {
                shifted_char(ev, c)
            } else {
                c
            },
        ),
    }
}

/// xterm's ctrl+key control byte, if the key has one.
fn ctrl_byte(ev: &KeyEvent<'_>, c: char) -> Option<u8> {
    // Shifted symbols first (ctrl+shift+2 is ctrl+@ and so on).
    match single_char(ev.text) {
        Some('@') => return Some(0x00),
        Some('^') => return Some(0x1e),
        Some('_') => return Some(0x1f),
        Some('?') => return Some(0x7f),
        _ => {}
    }
    Some(match c {
        'a'..='z' => c as u8 - b'a' + 1,
        'A'..='Z' => c as u8 - b'A' + 1,
        '@' | ' ' | '2' | '`' => 0x00,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' | '~' => 0x1e,
        '_' | '-' | '/' | '7' => 0x1f,
        '?' | '8' => 0x7f,
        _ => return None,
    })
}

/// xterm application-keypad final byte for a keypad char.
fn keypad_ss3(c: char) -> Option<u8> {
    Some(match c {
        '0'..='9' => b'p' + (c as u8 - b'0'),
        '.' => b'n',
        '/' => b'o',
        '*' => b'j',
        '-' => b'm',
        '+' => b'k',
        '=' => b'X',
        ',' => b'l',
        _ => return None,
    })
}

/// `CSI 1 ; p <letter>` or the unmodified form.
fn push_letter_form(out: &mut Vec<u8>, letter: u8, param: u32, ss3_when_plain: bool) {
    if param <= 1 {
        out.extend_from_slice(if ss3_when_plain { SS3 } else { CSI });
    } else {
        out.extend_from_slice(CSI);
        out.extend_from_slice(b"1;");
        push_num(out, param);
    }
    out.push(letter);
}

fn push_tilde_form(out: &mut Vec<u8>, n: u32, param: u32) {
    out.extend_from_slice(CSI);
    push_num(out, n);
    if param > 1 {
        out.push(b';');
        push_num(out, param);
    }
    out.push(b'~');
}

/// Legacy (xterm) functional keys: cursor, editing and function keys. False for other keys.
fn legacy_functional(key: Key, param: u32, app_cursor: bool, out: &mut Vec<u8>) -> bool {
    let cursor_letter = match key {
        Key::Up => Some(b'A'),
        Key::Down => Some(b'B'),
        Key::Right => Some(b'C'),
        Key::Left => Some(b'D'),
        Key::Home => Some(b'H'),
        Key::End => Some(b'F'),
        _ => None,
    };
    if let Some(l) = cursor_letter {
        push_letter_form(out, l, param, app_cursor);
        return true;
    }
    let tilde = match key {
        Key::Insert => 2,
        Key::Delete => 3,
        Key::PageUp => 5,
        Key::PageDown => 6,
        Key::F(n) => {
            if n == 0 || n > 48 {
                return false;
            }
            if n > 12 {
                // xterm: F13-F24 are shift+F1..F12, F25-F36 ctrl+F1..F12, F37-F48 ctrl+shift.
                let idx = n - 1;
                let group_bits = [0u32, 1, 4, 5][usize::from(idx / 12)];
                let p = 1 + ((param - 1) | group_bits);
                return legacy_functional(Key::F(idx % 12 + 1), p, app_cursor, out);
            }
            match n {
                1..=4 => {
                    push_letter_form(out, b"PQRS"[usize::from(n - 1)], param, true);
                    return true;
                }
                5 => 15,
                6 => 17,
                7 => 18,
                8 => 19,
                9 => 20,
                10 => 21,
                11 => 23,
                _ => 24,
            }
        }
        _ => return false,
    };
    push_tilde_form(out, tilde, param);
    true
}

fn encode_legacy(ev: &KeyEvent<'_>, modes: &Modes, out: &mut Vec<u8>) -> bool {
    let m = ev.mods;
    let alt_prefix = |out: &mut Vec<u8>| {
        if m.alt {
            out.push(ESC);
        }
    };
    match ev.key {
        Key::Enter => {
            alt_prefix(out);
            out.push(b'\r');
        }
        Key::KeypadEnter => {
            if modes.app_keypad && !m.any() {
                out.extend_from_slice(b"\x1bOM");
            } else {
                alt_prefix(out);
                out.push(b'\r');
            }
        }
        Key::Tab => {
            alt_prefix(out);
            if m.shift {
                out.extend_from_slice(b"\x1b[Z");
            } else {
                out.push(b'\t');
            }
        }
        Key::Backspace => {
            alt_prefix(out);
            out.push(if m.ctrl { 0x08 } else { 0x7f });
        }
        Key::Escape => {
            alt_prefix(out);
            out.push(ESC);
        }
        Key::Space => {
            alt_prefix(out);
            out.push(if m.ctrl { 0x00 } else { b' ' });
        }
        Key::Char(c) => {
            alt_prefix(out);
            match ctrl_byte(ev, c) {
                Some(b) if m.ctrl => out.push(b),
                _ => push_text(ev, c, out),
            }
        }
        Key::Keypad(c) => match keypad_ss3(c) {
            Some(f) if modes.app_keypad => {
                out.extend_from_slice(SS3);
                out.push(f);
            }
            _ => {
                alt_prefix(out);
                match ev.text {
                    Some(t) if !t.is_empty() => out.extend_from_slice(t.as_bytes()),
                    _ => push_char(out, c),
                }
            }
        },
        k => return legacy_functional(k, legacy_param(m), modes.app_cursor, out),
    }
    true
}

/// xterm modifyOtherKeys: `CSI 27 ; mod ; code ~` for the keys that need it at the current
/// level. Returns false when the key should use the legacy encoding instead.
fn encode_modify_other_keys(ev: &KeyEvent<'_>, modes: &Modes, out: &mut Vec<u8>) -> bool {
    let m = ev.mods;
    if !(m.shift || m.alt || m.ctrl) {
        return false;
    }
    let shift_only = m.shift && !m.alt && !m.ctrl;
    let (code, use27) = match ev.key {
        Key::Char(c) => {
            let ch = if m.shift { shifted_char(ev, c) } else { c };
            let level1 =
                m.ctrl && ((m.shift && c.is_ascii_alphabetic()) || ctrl_byte(ev, c).is_none());
            (
                ch as u32,
                if modes.modify_other_keys >= 2 {
                    !shift_only
                } else {
                    level1
                },
            )
        }
        Key::Space => (
            32,
            if modes.modify_other_keys >= 2 {
                !shift_only
            } else {
                m.ctrl && m.shift
            },
        ),
        Key::Enter => (13, modes.modify_other_keys >= 2 || m.ctrl || m.shift),
        Key::Tab => (9, modes.modify_other_keys >= 2 || m.ctrl),
        Key::Backspace => (127, modes.modify_other_keys >= 2 || m.shift),
        Key::Escape => (27, modes.modify_other_keys >= 2 || m.ctrl || m.shift),
        _ => return false,
    };
    if !use27 {
        return false;
    }
    out.extend_from_slice(b"\x1b[27;");
    push_num(out, legacy_param(m));
    out.push(b';');
    push_num(out, code);
    out.push(b'~');
    true
}

/// How a key is serialized under the kitty protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KittyForm {
    /// `CSI code ... u`
    Code(u32),
    /// `CSI n ; mods ~`
    Tilde(u32),
    /// `CSI 1 ; mods <letter>`
    Letter(u8),
}

fn kitty_form(key: Key) -> Option<KittyForm> {
    use KittyForm::{Code, Letter, Tilde};
    Some(match key {
        Key::Char(c) => {
            let mut lower = c.to_lowercase();
            let l = match (lower.next(), lower.next()) {
                (Some(l), None) => l,
                _ => c,
            };
            Code(l as u32)
        }
        Key::Space => Code(32),
        Key::Enter => Code(13),
        Key::Tab => Code(9),
        Key::Backspace => Code(127),
        Key::Escape => Code(27),
        Key::Up => Letter(b'A'),
        Key::Down => Letter(b'B'),
        Key::Right => Letter(b'C'),
        Key::Left => Letter(b'D'),
        Key::Home => Letter(b'H'),
        Key::End => Letter(b'F'),
        Key::Insert => Tilde(2),
        Key::Delete => Tilde(3),
        Key::PageUp => Tilde(5),
        Key::PageDown => Tilde(6),
        Key::F(1) => Letter(b'P'),
        Key::F(2) => Letter(b'Q'),
        Key::F(3) => Tilde(13),
        Key::F(4) => Letter(b'S'),
        Key::F(5) => Tilde(15),
        Key::F(6) => Tilde(17),
        Key::F(7) => Tilde(18),
        Key::F(8) => Tilde(19),
        Key::F(9) => Tilde(20),
        Key::F(10) => Tilde(21),
        Key::F(11) => Tilde(23),
        Key::F(12) => Tilde(24),
        Key::F(n @ 13..=35) => Code(KITTY_F13 + u32::from(n - 13)),
        Key::F(_) => return None,
        Key::Keypad(c) => Code(match c {
            '0'..='9' => KITTY_KP_0 + u32::from(c as u8 - b'0'),
            '.' => KITTY_KP_0 + 10,
            '/' => KITTY_KP_0 + 11,
            '*' => KITTY_KP_0 + 12,
            '-' => KITTY_KP_0 + 13,
            '+' => KITTY_KP_0 + 14,
            '=' => KITTY_KP_0 + 16,
            ',' => KITTY_KP_0 + 17,
            _ => return None,
        }),
        Key::KeypadEnter => Code(KITTY_KP_ENTER),
        Key::CapsLock => Code(KITTY_CAPS_LOCK),
        Key::ScrollLock => Code(KITTY_SCROLL_LOCK),
        Key::NumLock => Code(KITTY_NUM_LOCK),
        Key::PrintScreen => Code(KITTY_PRINT_SCREEN),
        Key::Pause => Code(KITTY_PAUSE),
        Key::Menu => Code(KITTY_MENU),
        Key::LeftShift => Code(KITTY_LEFT_SHIFT),
        Key::LeftControl => Code(KITTY_LEFT_SHIFT + 1),
        Key::LeftAlt => Code(KITTY_LEFT_SHIFT + 2),
        Key::LeftSuper => Code(KITTY_LEFT_SHIFT + 3),
        Key::RightShift => Code(KITTY_LEFT_SHIFT + 6),
        Key::RightControl => Code(KITTY_LEFT_SHIFT + 7),
        Key::RightAlt => Code(KITTY_LEFT_SHIFT + 8),
        Key::RightSuper => Code(KITTY_LEFT_SHIFT + 9),
    })
}

fn encode_kitty(ev: &KeyEvent<'_>, modes: &Modes, out: &mut Vec<u8>) -> bool {
    let flags = modes.kitty_flags;
    let report_events = flags & 2 != 0;
    let report_alternates = flags & 4 != 0;
    let all_keys = flags & 8 != 0;
    let assoc_text = flags & 16 != 0 && all_keys;
    let release = ev.action == KeyAction::Release;
    let key = ev.key;

    if release && !report_events {
        return false;
    }
    if is_modifier_or_lock(key) && !all_keys {
        return false;
    }
    let Some(form) = kitty_form(key) else {
        return false;
    };

    let mut mods = ev.mods;
    // A modifier key's own bit is set while it is down (kitty: shift press is `57441;2u`).
    if !release {
        match key {
            Key::LeftShift | Key::RightShift => mods.shift = true,
            Key::LeftControl | Key::RightControl => mods.ctrl = true,
            Key::LeftAlt | Key::RightAlt => mods.alt = true,
            Key::LeftSuper | Key::RightSuper => mods.super_ = true,
            _ => {}
        }
    }
    let text_key = matches!(key, Key::Char(_) | Key::Space | Key::Keypad(_));

    if !all_keys {
        let plain = !mods.any();
        match key {
            // Enter/Tab/Backspace keep their legacy bytes unmodified and have no releases.
            Key::Enter | Key::KeypadEnter | Key::Tab | Key::Backspace => {
                if release {
                    return false;
                }
                if plain {
                    out.push(match key {
                        Key::Tab => b'\t',
                        Key::Backspace => 0x7f,
                        _ => b'\r',
                    });
                    return true;
                }
            }
            Key::Char(c) | Key::Keypad(c)
                if !release && !(mods.alt || mods.ctrl || mods.super_) =>
            {
                // Text keys (also with shift) send their text.
                if let Key::Keypad(_) = key {
                    match ev.text {
                        Some(t) if !t.is_empty() => out.extend_from_slice(t.as_bytes()),
                        _ => push_char(out, c),
                    }
                } else {
                    push_text(ev, c, out);
                }
                return true;
            }
            // Space sends text, except shift+space which is reported so it can be bound.
            Key::Space if !release && !mods.any() => {
                match ev.text {
                    Some(t) if !t.is_empty() => out.extend_from_slice(t.as_bytes()),
                    _ => out.push(b' '),
                }
                return true;
            }
            Key::Escape => {}
            _ if !release && plain && !matches!(form, KittyForm::Code(_)) => {
                return legacy_functional(key, 1, modes.app_cursor, out);
            }
            _ => {}
        }
        if text_key {
            // Lock modifiers are not reported for text-producing keys.
            mods.caps_lock = false;
            mods.num_lock = false;
        }
    }

    let param = mods.param();
    let event = match ev.action {
        KeyAction::Press => 1,
        KeyAction::Repeat if report_events => 2,
        KeyAction::Repeat => 1,
        KeyAction::Release => 3,
    };
    let need_mods = param > 1 || event > 1;
    let push_mods = |out: &mut Vec<u8>| {
        push_num(out, param);
        if event > 1 {
            out.push(b':');
            push_num(out, event);
        }
    };

    out.extend_from_slice(CSI);
    match form {
        KittyForm::Letter(l) => {
            if need_mods {
                out.extend_from_slice(b"1;");
                push_mods(out);
            }
            out.push(l);
        }
        KittyForm::Tilde(n) => {
            push_num(out, n);
            if need_mods {
                out.push(b';');
                push_mods(out);
            }
            out.push(b'~');
        }
        KittyForm::Code(code) => {
            push_num(out, code);
            if report_alternates && let Key::Char(c) = key {
                let shifted = if mods.shift {
                    Some(shifted_char(ev, c) as u32)
                } else {
                    None
                }
                .filter(|&s| s != code);
                let base = ev.base_layout.map(|b| b as u32).filter(|&b| b != code);
                if shifted.is_some() || base.is_some() {
                    out.push(b':');
                    if let Some(s) = shifted {
                        push_num(out, s);
                    }
                    if let Some(b) = base {
                        out.push(b':');
                        push_num(out, b);
                    }
                }
            }
            let text = if assoc_text && !release {
                ev.text.filter(|t| t.chars().any(|c| !is_control(c)))
            } else {
                None
            };
            if need_mods || text.is_some() {
                out.push(b';');
                if need_mods {
                    push_mods(out);
                }
            }
            if let Some(t) = text {
                out.push(b';');
                let mut first = true;
                for c in t.chars().filter(|&c| !is_control(c)) {
                    if !first {
                        out.push(b':');
                    }
                    first = false;
                    push_num(out, c as u32);
                }
            }
            out.push(b'u');
        }
    }
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    /// Plain motion with no button held.
    None,
    WheelUp,
    WheelDown,
    WheelLeft,
    WheelRight,
    Back,
    Forward,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseAction {
    Press,
    Release,
    /// Motion (with `button` held, or `MouseButton::None`).
    Move,
}

/// Encode a mouse event at 0-based cell (col, row). Returns false when the pane's mouse mode
/// does not want it (then the GUI handles the mouse itself: selection, scrolling).
pub fn encode_mouse(
    button: MouseButton,
    action: MouseAction,
    col: usize,
    row: usize,
    mods: Mods,
    modes: &Modes,
    out: &mut Vec<u8>,
) -> bool {
    if !modes.mouse {
        return false;
    }
    let wheel = matches!(
        button,
        MouseButton::WheelUp
            | MouseButton::WheelDown
            | MouseButton::WheelLeft
            | MouseButton::WheelRight
    );
    match action {
        MouseAction::Move => {
            let held = !matches!(button, MouseButton::None) && !wheel;
            if !(modes.mouse_motion || (modes.mouse_drag && held)) {
                return false;
            }
        }
        // Wheels have no release; a press needs a button.
        MouseAction::Release if wheel => return false,
        _ if matches!(button, MouseButton::None) && action == MouseAction::Press => return false,
        _ => {}
    }
    let mut code: u32 = match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
        MouseButton::None => 3,
        MouseButton::WheelUp => 64,
        MouseButton::WheelDown => 65,
        MouseButton::WheelLeft => 66,
        MouseButton::WheelRight => 67,
        MouseButton::Back => 128,
        MouseButton::Forward => 129,
    };
    if action == MouseAction::Move {
        code += 32;
    }
    let mod_bits = 4 * u32::from(mods.shift) + 8 * u32::from(mods.alt) + 16 * u32::from(mods.ctrl);

    if modes.sgr_mouse {
        let (Ok(x), Ok(y)) = (u32::try_from(col), u32::try_from(row)) else {
            return false;
        };
        out.extend_from_slice(b"\x1b[<");
        push_num(out, code + mod_bits);
        out.push(b';');
        push_num(out, x.saturating_add(1));
        out.push(b';');
        push_num(out, y.saturating_add(1));
        out.push(if action == MouseAction::Release {
            b'm'
        } else {
            b'M'
        });
        return true;
    }

    // X10 / normal encoding: one byte per field, +32 offsets.
    if col > 222 || row > 222 {
        return false;
    }
    if action == MouseAction::Release {
        code = 3;
    }
    let cb = code + mod_bits + 32;
    let Ok(cb) = u8::try_from(cb) else {
        return false;
    };
    out.extend_from_slice(b"\x1b[M");
    out.push(cb);
    out.push(col as u8 + 33);
    out.push(row as u8 + 33);
    true
}

/// Like [`encode_mouse`], plus SGR-pixel reports (DECSET 1016): with `modes.sgr_pixels` the
/// event is sent in SGR form with `px` (0-based pixel position inside the pane's text area)
/// instead of the cell. Without it this is exactly `encode_mouse` at (col, row).
#[allow(clippy::too_many_arguments)]
pub fn encode_mouse_px(
    button: MouseButton,
    action: MouseAction,
    col: usize,
    row: usize,
    px: (u32, u32),
    mods: Mods,
    modes: &Modes,
    out: &mut Vec<u8>,
) -> bool {
    if !modes.sgr_pixels {
        return encode_mouse(button, action, col, row, mods, modes, out);
    }
    let m = Modes {
        sgr_mouse: true,
        sgr_pixels: false,
        ..*modes
    };
    let (x, y) = (px.0 as usize, px.1 as usize);
    encode_mouse(button, action, x, y, mods, &m, out)
}

/// Focus in/out report (`CSI I` / `CSI O`), only when the program enabled focus events.
pub fn encode_focus(focused: bool, modes: &Modes, out: &mut Vec<u8>) -> bool {
    if !modes.focus_events {
        return false;
    }
    out.extend_from_slice(if focused { b"\x1b[I" } else { b"\x1b[O" });
    true
}

/// Paste: bracketed when the program asked for it (any `ESC[201~` inside is removed so the paste
/// cannot end the bracket early); otherwise newlines become CR.
pub fn encode_paste(text: &[u8], modes: &Modes, out: &mut Vec<u8>) {
    const END: &[u8] = b"\x1b[201~";
    if modes.bracketed_paste {
        out.reserve(text.len() + 12);
        out.extend_from_slice(b"\x1b[200~");
        let start = out.len();
        for &b in text {
            out.push(b);
            // Checking the output (not the input) also removes markers that only form once an
            // inner marker has been removed, e.g. `ESC[20` `ESC[201~` `1~`.
            if b == b'~' && out.len() - start >= END.len() && out.ends_with(END) {
                out.truncate(out.len() - END.len());
            }
        }
        out.extend_from_slice(END);
    } else {
        out.reserve(text.len());
        let mut prev_cr = false;
        for &b in text {
            match b {
                b'\n' if prev_cr => {}
                b'\n' => out.push(b'\r'),
                _ => out.push(b),
            }
            prev_cr = b == b'\r';
        }
    }
}

/// Wheel on the alternate screen without mouse reporting ("alternate scroll" mode):
/// arrow keys instead. Returns false when not applicable.
pub fn encode_alternate_scroll(lines: i32, modes: &Modes, out: &mut Vec<u8>) -> bool {
    if !(modes.alt_screen && modes.alternate_scroll && !modes.mouse) || lines == 0 {
        return false;
    }
    let seq: &[u8] = match (modes.app_cursor, lines > 0) {
        (true, true) => b"\x1bOA",
        (true, false) => b"\x1bOB",
        (false, true) => b"\x1b[A",
        (false, false) => b"\x1b[B",
    };
    for _ in 0..lines.unsigned_abs() {
        out.extend_from_slice(seq);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIFT: Mods = Mods {
        shift: true,
        ..Mods::NONE
    };
    const ALT: Mods = Mods {
        alt: true,
        ..Mods::NONE
    };
    const CTRL: Mods = Mods {
        ctrl: true,
        ..Mods::NONE
    };
    const SUPER: Mods = Mods {
        super_: true,
        ..Mods::NONE
    };
    const CTRL_SHIFT: Mods = Mods {
        ctrl: true,
        shift: true,
        ..Mods::NONE
    };
    const CTRL_ALT: Mods = Mods {
        ctrl: true,
        alt: true,
        ..Mods::NONE
    };

    fn kitty(flags: u8) -> Modes {
        Modes {
            kitty_flags: flags,
            ..Modes::default()
        }
    }
    fn mok(level: u8) -> Modes {
        Modes {
            modify_other_keys: level,
            ..Modes::default()
        }
    }

    fn enc(ev: KeyEvent<'_>, modes: &Modes) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        if encode_key(&ev, modes, &mut out) {
            Some(out)
        } else {
            None
        }
    }
    fn key(k: Key, m: Mods, text: Option<&str>, modes: &Modes) -> Option<Vec<u8>> {
        enc(KeyEvent::new(k, m, text), modes)
    }
    fn s(b: &[u8]) -> Option<Vec<u8>> {
        Some(b.to_vec())
    }
    fn ch(c: char) -> Key {
        Key::Char(c)
    }

    // ---- legacy ----

    #[test]
    fn legacy_text_and_ctrl() {
        let m = Modes::default();
        assert_eq!(key(ch('a'), Mods::NONE, Some("a"), &m), s(b"a"));
        assert_eq!(key(ch('a'), SHIFT, Some("A"), &m), s(b"A"));
        assert_eq!(key(ch('e'), Mods::NONE, Some("é"), &m), s("é".as_bytes()));
        assert_eq!(key(ch('a'), CTRL, None, &m), s(b"\x01"));
        assert_eq!(key(ch('z'), CTRL, None, &m), s(b"\x1a"));
        assert_eq!(key(ch('a'), CTRL_SHIFT, None, &m), s(b"\x01"));
        assert_eq!(key(ch('['), CTRL, None, &m), s(b"\x1b"));
        assert_eq!(key(ch('\\'), CTRL, None, &m), s(b"\x1c"));
        assert_eq!(key(ch(']'), CTRL, None, &m), s(b"\x1d"));
        assert_eq!(key(ch('6'), CTRL, None, &m), s(b"\x1e"));
        assert_eq!(key(ch('6'), CTRL_SHIFT, Some("^"), &m), s(b"\x1e"));
        assert_eq!(key(ch('-'), CTRL, None, &m), s(b"\x1f"));
        assert_eq!(key(ch('/'), CTRL, None, &m), s(b"\x1f"));
        assert_eq!(key(ch('/'), CTRL_SHIFT, Some("?"), &m), s(b"\x7f"));
        assert_eq!(key(ch('2'), CTRL, None, &m), s(b"\x00"));
        assert_eq!(key(Key::Space, CTRL, None, &m), s(b"\x00"));
    }

    #[test]
    fn legacy_alt_and_specials() {
        let m = Modes::default();
        assert_eq!(key(ch('x'), ALT, Some("x"), &m), s(b"\x1bx"));
        assert_eq!(key(ch('a'), CTRL_ALT, None, &m), s(b"\x1b\x01"));
        assert_eq!(key(Key::Enter, Mods::NONE, None, &m), s(b"\r"));
        assert_eq!(key(Key::Enter, ALT, None, &m), s(b"\x1b\r"));
        assert_eq!(key(Key::Tab, Mods::NONE, None, &m), s(b"\t"));
        assert_eq!(key(Key::Tab, SHIFT, None, &m), s(b"\x1b[Z"));
        assert_eq!(key(Key::Backspace, Mods::NONE, None, &m), s(b"\x7f"));
        assert_eq!(key(Key::Backspace, CTRL, None, &m), s(b"\x08"));
        assert_eq!(key(Key::Backspace, ALT, None, &m), s(b"\x1b\x7f"));
        assert_eq!(key(Key::Escape, Mods::NONE, None, &m), s(b"\x1b"));
        assert_eq!(key(Key::Space, Mods::NONE, Some(" "), &m), s(b" "));
        assert_eq!(key(Key::Space, ALT, None, &m), s(b"\x1b "));
    }

    #[test]
    fn legacy_cursor_and_function_keys() {
        let m = Modes::default();
        let app = Modes {
            app_cursor: true,
            ..Modes::default()
        };
        assert_eq!(key(Key::Up, Mods::NONE, None, &m), s(b"\x1b[A"));
        assert_eq!(key(Key::Left, Mods::NONE, None, &m), s(b"\x1b[D"));
        assert_eq!(key(Key::Up, Mods::NONE, None, &app), s(b"\x1bOA"));
        assert_eq!(key(Key::Left, CTRL, None, &m), s(b"\x1b[1;5D"));
        assert_eq!(key(Key::Left, CTRL, None, &app), s(b"\x1b[1;5D"));
        assert_eq!(key(Key::Home, Mods::NONE, None, &m), s(b"\x1b[H"));
        assert_eq!(key(Key::End, Mods::NONE, None, &app), s(b"\x1bOF"));
        assert_eq!(key(Key::Home, SHIFT, None, &m), s(b"\x1b[1;2H"));
        assert_eq!(key(Key::Insert, Mods::NONE, None, &m), s(b"\x1b[2~"));
        assert_eq!(key(Key::Delete, Mods::NONE, None, &m), s(b"\x1b[3~"));
        assert_eq!(key(Key::Delete, CTRL, None, &m), s(b"\x1b[3;5~"));
        assert_eq!(key(Key::PageUp, Mods::NONE, None, &m), s(b"\x1b[5~"));
        assert_eq!(key(Key::PageDown, Mods::NONE, None, &m), s(b"\x1b[6~"));
        assert_eq!(key(Key::F(1), Mods::NONE, None, &m), s(b"\x1bOP"));
        assert_eq!(key(Key::F(3), Mods::NONE, None, &m), s(b"\x1bOR"));
        assert_eq!(key(Key::F(1), SHIFT, None, &m), s(b"\x1b[1;2P"));
        assert_eq!(key(Key::F(5), Mods::NONE, None, &m), s(b"\x1b[15~"));
        assert_eq!(key(Key::F(10), Mods::NONE, None, &m), s(b"\x1b[21~"));
        assert_eq!(key(Key::F(11), Mods::NONE, None, &m), s(b"\x1b[23~"));
        assert_eq!(key(Key::F(12), CTRL, None, &m), s(b"\x1b[24;5~"));
        assert_eq!(key(Key::F(13), Mods::NONE, None, &m), s(b"\x1b[1;2P"));
        assert_eq!(key(Key::F(17), Mods::NONE, None, &m), s(b"\x1b[15;2~"));
        assert_eq!(key(Key::F(20), Mods::NONE, None, &m), s(b"\x1b[19;2~"));
    }

    #[test]
    fn legacy_keypad() {
        let m = Modes::default();
        let app = Modes {
            app_keypad: true,
            ..Modes::default()
        };
        assert_eq!(key(Key::Keypad('5'), Mods::NONE, Some("5"), &m), s(b"5"));
        assert_eq!(
            key(Key::Keypad('5'), Mods::NONE, Some("5"), &app),
            s(b"\x1bOu")
        );
        assert_eq!(
            key(Key::Keypad('+'), Mods::NONE, Some("+"), &app),
            s(b"\x1bOk")
        );
        assert_eq!(key(Key::KeypadEnter, Mods::NONE, None, &m), s(b"\r"));
        assert_eq!(key(Key::KeypadEnter, Mods::NONE, None, &app), s(b"\x1bOM"));
    }

    #[test]
    fn legacy_dropped_events() {
        let m = Modes::default();
        assert_eq!(key(ch('c'), SUPER, Some("c"), &m), None);
        assert_eq!(key(Key::Enter, SUPER, None, &m), None);
        assert_eq!(key(Key::LeftShift, SHIFT, None, &m), None);
        assert_eq!(key(Key::CapsLock, Mods::NONE, None, &m), None);
        let mut ev = KeyEvent::new(ch('a'), Mods::NONE, Some("a"));
        ev.action = KeyAction::Release;
        assert_eq!(enc(ev, &m), None);
        ev.action = KeyAction::Repeat;
        assert_eq!(enc(ev, &m), s(b"a"));
        assert_eq!(key(ch('c'), SUPER, Some("c"), &mok(2)), None);
    }

    // ---- modifyOtherKeys ----

    #[test]
    fn modify_other_keys_level2() {
        let m = mok(2);
        assert_eq!(key(ch('a'), CTRL, None, &m), s(b"\x1b[27;5;97~"));
        assert_eq!(key(ch('x'), ALT, Some("x"), &m), s(b"\x1b[27;3;120~"));
        assert_eq!(key(ch('a'), SHIFT, Some("A"), &m), s(b"A"));
        assert_eq!(key(ch('a'), CTRL_SHIFT, None, &m), s(b"\x1b[27;6;65~"));
        assert_eq!(key(Key::Enter, SHIFT, None, &m), s(b"\x1b[27;2;13~"));
        assert_eq!(key(Key::Enter, CTRL, None, &m), s(b"\x1b[27;5;13~"));
        assert_eq!(key(Key::Tab, CTRL, None, &m), s(b"\x1b[27;5;9~"));
        assert_eq!(key(Key::Escape, ALT, None, &m), s(b"\x1b[27;3;27~"));
        assert_eq!(key(Key::Backspace, CTRL, None, &m), s(b"\x1b[27;5;127~"));
        assert_eq!(key(Key::Enter, Mods::NONE, None, &m), s(b"\r"));
        assert_eq!(key(Key::Left, CTRL, None, &m), s(b"\x1b[1;5D"));
        assert_eq!(key(ch('a'), Mods::NONE, Some("a"), &m), s(b"a"));
    }

    #[test]
    fn modify_other_keys_level1() {
        let m = mok(1);
        assert_eq!(key(ch('a'), CTRL, None, &m), s(b"\x01"));
        assert_eq!(key(ch('x'), ALT, Some("x"), &m), s(b"\x1bx"));
        assert_eq!(key(Key::Enter, CTRL, None, &m), s(b"\x1b[27;5;13~"));
        assert_eq!(key(Key::Enter, SHIFT, None, &m), s(b"\x1b[27;2;13~"));
        assert_eq!(key(Key::Enter, ALT, None, &m), s(b"\x1b\r"));
        assert_eq!(key(Key::Tab, CTRL, None, &m), s(b"\x1b[27;5;9~"));
        assert_eq!(key(Key::Tab, SHIFT, None, &m), s(b"\x1b[Z"));
        assert_eq!(key(ch('a'), CTRL_SHIFT, None, &m), s(b"\x1b[27;6;65~"));
        assert_eq!(key(ch('1'), CTRL, None, &m), s(b"\x1b[27;5;49~"));
        assert_eq!(key(ch(','), CTRL, None, &m), s(b"\x1b[27;5;44~"));
        assert_eq!(key(ch('2'), CTRL, None, &m), s(b"\x00"));
    }

    // ---- kitty ----

    #[test]
    fn kitty_disambiguate_spec_examples() {
        let m = kitty(1);
        assert_eq!(key(Key::Escape, Mods::NONE, None, &m), s(b"\x1b[27u"));
        assert_eq!(key(ch('a'), CTRL, None, &m), s(b"\x1b[97;5u"));
        assert_eq!(key(ch('a'), ALT, Some("a"), &m), s(b"\x1b[97;3u"));
        assert_eq!(key(ch('a'), SHIFT, Some("A"), &m), s(b"A"));
        assert_eq!(key(ch('a'), Mods::NONE, Some("a"), &m), s(b"a"));
        assert_eq!(key(ch('a'), CTRL_SHIFT, None, &m), s(b"\x1b[97;6u"));
        assert_eq!(key(ch('a'), CTRL_ALT, None, &m), s(b"\x1b[97;7u"));
        assert_eq!(key(Key::Enter, CTRL, None, &m), s(b"\x1b[13;5u"));
        assert_eq!(key(Key::Enter, SHIFT, None, &m), s(b"\x1b[13;2u"));
        assert_eq!(key(Key::Enter, SUPER, None, &m), s(b"\x1b[13;9u"));
        assert_eq!(key(Key::Left, CTRL, None, &m), s(b"\x1b[1;5D"));
        assert_eq!(key(Key::F(5), Mods::NONE, None, &m), s(b"\x1b[15~"));
        assert_eq!(key(Key::Escape, SHIFT, None, &m), s(b"\x1b[27;2u"));
    }

    #[test]
    fn kitty_disambiguate_distinct_keys() {
        let m = kitty(1);
        let all = [
            key(Key::Enter, Mods::NONE, None, &m),
            key(Key::Enter, CTRL, None, &m),
            key(Key::Enter, SHIFT, None, &m),
            key(Key::Enter, SUPER, None, &m),
            key(Key::Tab, Mods::NONE, None, &m),
            key(Key::Tab, CTRL, None, &m),
            key(Key::Tab, CTRL_SHIFT, None, &m),
            key(Key::Tab, SHIFT, None, &m),
            key(Key::Space, Mods::NONE, Some(" "), &m),
            key(Key::Space, SHIFT, Some(" "), &m),
            key(ch('i'), CTRL, None, &m),
            key(ch('m'), CTRL, None, &m),
            key(ch('['), CTRL, None, &m),
            key(Key::Escape, Mods::NONE, None, &m),
        ];
        for (i, a) in all.iter().enumerate() {
            assert!(a.is_some(), "event {i} produced nothing");
            for b in &all[i + 1..] {
                assert_ne!(a, b);
            }
        }
        assert_eq!(all[4], s(b"\t"));
        assert_eq!(all[6], s(b"\x1b[9;6u"));
        assert_eq!(all[9], s(b"\x1b[32;2u"));
        assert_eq!(all[10], s(b"\x1b[105;5u"));
        assert_eq!(all[12], s(b"\x1b[91;5u"));
    }

    #[test]
    fn kitty_functional_unmodified_stays_legacy() {
        let m = kitty(1);
        let app = Modes {
            app_cursor: true,
            kitty_flags: 1,
            ..Modes::default()
        };
        assert_eq!(key(Key::Up, Mods::NONE, None, &m), s(b"\x1b[A"));
        assert_eq!(key(Key::Up, Mods::NONE, None, &app), s(b"\x1bOA"));
        assert_eq!(key(Key::F(1), Mods::NONE, None, &m), s(b"\x1bOP"));
        assert_eq!(key(Key::F(3), CTRL, None, &m), s(b"\x1b[13;5~"));
        assert_eq!(key(Key::F(1), CTRL, None, &m), s(b"\x1b[1;5P"));
        assert_eq!(key(Key::F(13), Mods::NONE, None, &m), s(b"\x1b[57376u"));
        assert_eq!(key(Key::Keypad('0'), CTRL, None, &m), s(b"\x1b[57399;5u"));
        assert_eq!(key(Key::Keypad('0'), Mods::NONE, Some("0"), &m), s(b"0"));
        assert_eq!(key(Key::LeftShift, SHIFT, None, &m), None);
    }

    #[test]
    fn kitty_event_types() {
        let m = kitty(1 | 2);
        let mut ev = KeyEvent::new(ch('a'), Mods::NONE, Some("a"));
        ev.action = KeyAction::Release;
        assert_eq!(enc(ev, &m), s(b"\x1b[97;1:3u"));
        assert_eq!(enc(ev, &kitty(1)), None);
        ev.action = KeyAction::Repeat;
        assert_eq!(enc(ev, &m), s(b"a"));
        let mut ev = KeyEvent::new(ch('a'), CTRL, None);
        ev.action = KeyAction::Repeat;
        assert_eq!(enc(ev, &m), s(b"\x1b[97;5:2u"));
        ev.action = KeyAction::Release;
        assert_eq!(enc(ev, &m), s(b"\x1b[97;5:3u"));
        let mut ev = KeyEvent::new(Key::Enter, Mods::NONE, None);
        ev.action = KeyAction::Release;
        assert_eq!(enc(ev, &m), None);
        assert_eq!(enc(ev, &kitty(2 | 8)), s(b"\x1b[13;1:3u"));
        let mut ev = KeyEvent::new(Key::Up, Mods::NONE, None);
        ev.action = KeyAction::Release;
        assert_eq!(enc(ev, &m), s(b"\x1b[1;1:3A"));
        let mut ev = KeyEvent::new(Key::PageUp, SHIFT, None);
        ev.action = KeyAction::Repeat;
        assert_eq!(enc(ev, &m), s(b"\x1b[5;2:2~"));
    }

    #[test]
    fn kitty_alternate_keys() {
        let m = kitty(1 | 4);
        let mut ev = KeyEvent::new(ch('a'), SHIFT, Some("A"));
        ev.shifted = Some('A');
        assert_eq!(enc(ev, &m), s(b"A"));
        assert_eq!(enc(ev, &kitty(8 | 4)), s(b"\x1b[97:65;2u"));
        // Shifted is only reported with shift held; base layout when different.
        let mut ev = KeyEvent::new(ch('a'), CTRL, None);
        ev.shifted = Some('A');
        assert_eq!(enc(ev, &m), s(b"\x1b[97;5u"));
        let mut ev = KeyEvent::new(Key::Char('ф'), CTRL, None);
        ev.base_layout = Some('a');
        assert_eq!(enc(ev, &m), s("\x1b[1092::97;5u".as_bytes()));
        let mut ev = KeyEvent::new(Key::Char('ф'), CTRL_SHIFT, None);
        ev.shifted = Some('Ф');
        ev.base_layout = Some('a');
        assert_eq!(enc(ev, &m), s(b"\x1b[1092:1060:97;6u"));
    }

    #[test]
    fn kitty_report_all_keys() {
        let m = kitty(8);
        assert_eq!(key(ch('a'), Mods::NONE, Some("a"), &m), s(b"\x1b[97u"));
        assert_eq!(key(ch('a'), SHIFT, Some("A"), &m), s(b"\x1b[97;2u"));
        assert_eq!(key(Key::Enter, Mods::NONE, None, &m), s(b"\x1b[13u"));
        assert_eq!(key(Key::Tab, Mods::NONE, None, &m), s(b"\x1b[9u"));
        assert_eq!(key(Key::Backspace, Mods::NONE, None, &m), s(b"\x1b[127u"));
        assert_eq!(key(Key::Space, Mods::NONE, Some(" "), &m), s(b"\x1b[32u"));
        assert_eq!(
            key(Key::LeftShift, Mods::NONE, None, &m),
            s(b"\x1b[57441;2u")
        );
        assert_eq!(
            key(Key::RightControl, Mods::NONE, None, &m),
            s(b"\x1b[57448;5u")
        );
        assert_eq!(key(Key::CapsLock, Mods::NONE, None, &m), s(b"\x1b[57358u"));
        assert_eq!(key(Key::Up, Mods::NONE, None, &m), s(b"\x1b[A"));
        let app = Modes {
            app_cursor: true,
            kitty_flags: 8,
            ..Modes::default()
        };
        assert_eq!(key(Key::Up, Mods::NONE, None, &app), s(b"\x1b[A"));
        assert_eq!(
            key(Key::Keypad('0'), Mods::NONE, Some("0"), &m),
            s(b"\x1b[57399u")
        );
        assert_eq!(
            key(Key::KeypadEnter, Mods::NONE, None, &m),
            s(b"\x1b[57414u")
        );
        // Lock modifiers are reported with "all keys".
        let caps = Mods {
            caps_lock: true,
            ..Mods::NONE
        };
        assert_eq!(key(ch('a'), caps, Some("A"), &m), s(b"\x1b[97;65u"));
        let mut ev = KeyEvent::new(Key::LeftShift, Mods::NONE, None);
        ev.action = KeyAction::Release;
        assert_eq!(enc(ev, &kitty(8 | 2)), s(b"\x1b[57441;1:3u"));
    }

    #[test]
    fn kitty_associated_text() {
        let m = kitty(8 | 16);
        assert_eq!(key(ch('a'), SHIFT, Some("A"), &m), s(b"\x1b[97;2;65u"));
        assert_eq!(key(ch('a'), Mods::NONE, Some("a"), &m), s(b"\x1b[97;;97u"));
        assert_eq!(key(ch('a'), CTRL, Some("\x01"), &m), s(b"\x1b[97;5u"));
        assert_eq!(
            key(ch('e'), Mods::NONE, Some("é"), &m),
            s(b"\x1b[101;;233u")
        );
        assert_eq!(key(Key::Enter, Mods::NONE, Some("\r"), &m), s(b"\x1b[13u"));
        // Undefined without flag 8: no text field.
        assert_eq!(
            key(ch('a'), CTRL, Some("a"), &kitty(1 | 16)),
            s(b"\x1b[97;5u")
        );
    }

    #[test]
    fn kitty_lock_mods_on_text_keys() {
        let m = kitty(1);
        let caps_ctrl = Mods {
            caps_lock: true,
            ctrl: true,
            ..Mods::NONE
        };
        assert_eq!(key(ch('a'), caps_ctrl, None, &m), s(b"\x1b[97;5u"));
        let caps = Mods {
            caps_lock: true,
            ..Mods::NONE
        };
        assert_eq!(key(ch('a'), caps, Some("A"), &m), s(b"A"));
        let num = Mods {
            num_lock: true,
            ..Mods::NONE
        };
        assert_eq!(key(Key::Up, num, None, &m), s(b"\x1b[A"));
        let num_ctrl = Mods {
            num_lock: true,
            ctrl: true,
            ..Mods::NONE
        };
        assert_eq!(key(Key::Up, num_ctrl, None, &m), s(b"\x1b[1;133A"));
    }

    // ---- mouse ----

    fn mouse(
        b: MouseButton,
        a: MouseAction,
        col: usize,
        row: usize,
        mods: Mods,
        modes: &Modes,
    ) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        if encode_mouse(b, a, col, row, mods, modes, &mut out) {
            Some(out)
        } else {
            None
        }
    }

    #[test]
    fn mouse_off_and_click_mode() {
        use MouseAction::*;
        use MouseButton::{Left, WheelDown, WheelUp};
        assert_eq!(
            mouse(Left, Press, 0, 0, Mods::NONE, &Modes::default()),
            None
        );
        let click = Modes {
            mouse: true,
            sgr_mouse: true,
            ..Modes::default()
        };
        assert_eq!(
            mouse(Left, Press, 0, 0, Mods::NONE, &click),
            s(b"\x1b[<0;1;1M")
        );
        assert_eq!(
            mouse(Left, Release, 4, 9, Mods::NONE, &click),
            s(b"\x1b[<0;5;10m")
        );
        assert_eq!(mouse(Left, Move, 4, 9, Mods::NONE, &click), None);
        assert_eq!(
            mouse(MouseButton::None, Move, 4, 9, Mods::NONE, &click),
            None
        );
        assert_eq!(
            mouse(WheelUp, Press, 1, 1, Mods::NONE, &click),
            s(b"\x1b[<64;2;2M")
        );
        assert_eq!(
            mouse(WheelDown, Press, 1, 1, CTRL, &click),
            s(b"\x1b[<81;2;2M")
        );
        assert_eq!(mouse(WheelUp, Release, 1, 1, Mods::NONE, &click), None);
    }

    #[test]
    fn mouse_sgr_motion_and_mods() {
        use MouseAction::*;
        use MouseButton::{Back, Forward, Left, Middle, Right, WheelRight};
        let drag = Modes {
            mouse: true,
            mouse_drag: true,
            sgr_mouse: true,
            ..Modes::default()
        };
        assert_eq!(
            mouse(Left, Move, 2, 3, Mods::NONE, &drag),
            s(b"\x1b[<32;3;4M")
        );
        assert_eq!(
            mouse(MouseButton::None, Move, 2, 3, Mods::NONE, &drag),
            None
        );
        let any = Modes {
            mouse: true,
            mouse_motion: true,
            sgr_mouse: true,
            ..Modes::default()
        };
        assert_eq!(
            mouse(MouseButton::None, Move, 2, 3, Mods::NONE, &any),
            s(b"\x1b[<35;3;4M")
        );
        assert_eq!(mouse(Right, Press, 0, 0, SHIFT, &any), s(b"\x1b[<6;1;1M"));
        assert_eq!(mouse(Middle, Press, 0, 0, ALT, &any), s(b"\x1b[<9;1;1M"));
        assert_eq!(
            mouse(Back, Press, 0, 0, Mods::NONE, &any),
            s(b"\x1b[<128;1;1M")
        );
        assert_eq!(
            mouse(Forward, Release, 0, 0, Mods::NONE, &any),
            s(b"\x1b[<129;1;1m")
        );
        assert_eq!(
            mouse(WheelRight, Press, 500, 300, Mods::NONE, &any),
            s(b"\x1b[<67;501;301M")
        );
    }

    #[test]
    fn mouse_x10() {
        use MouseAction::*;
        use MouseButton::{Left, Right, WheelDown};
        let m = Modes {
            mouse: true,
            mouse_drag: true,
            ..Modes::default()
        };
        assert_eq!(
            mouse(Left, Press, 0, 0, Mods::NONE, &m),
            s(&[0x1b, b'[', b'M', 32, 33, 33])
        );
        assert_eq!(
            mouse(Right, Release, 9, 4, Mods::NONE, &m),
            s(&[0x1b, b'[', b'M', 35, 42, 37])
        );
        assert_eq!(
            mouse(Left, Move, 1, 1, CTRL, &m),
            s(&[0x1b, b'[', b'M', 32 + 32 + 16, 34, 34])
        );
        assert_eq!(
            mouse(WheelDown, Press, 0, 0, Mods::NONE, &m),
            s(&[0x1b, b'[', b'M', 97, 33, 33])
        );
        assert_eq!(
            mouse(Left, Press, 222, 222, Mods::NONE, &m),
            s(&[0x1b, b'[', b'M', 32, 255, 255])
        );
        assert_eq!(mouse(Left, Press, 223, 0, Mods::NONE, &m), None);
        assert_eq!(mouse(Left, Press, 0, 300, Mods::NONE, &m), None);
    }

    // ---- paste, focus, alternate scroll ----

    fn paste(t: &[u8], bracketed: bool) -> Vec<u8> {
        let mut out = Vec::new();
        encode_paste(
            t,
            &Modes {
                bracketed_paste: bracketed,
                ..Modes::default()
            },
            &mut out,
        );
        out
    }

    #[test]
    fn paste_bracketed() {
        assert_eq!(paste(b"hi\n", true), b"\x1b[200~hi\n\x1b[201~");
        assert_eq!(paste(b"a\x1b[201~b", true), b"\x1b[200~ab\x1b[201~");
        assert_eq!(paste(b"\x1b[201~\x1b[201~", true), b"\x1b[200~\x1b[201~");
        assert_eq!(
            paste(b"x\x1b[20\x1b[201~1~y", true),
            b"\x1b[200~xy\x1b[201~"
        );
        assert_eq!(
            paste(b"\x00\xff\x1b[200~", true),
            b"\x1b[200~\x00\xff\x1b[200~\x1b[201~"
        );
        assert_eq!(paste(b"", true), b"\x1b[200~\x1b[201~");
    }

    #[test]
    fn paste_plain() {
        assert_eq!(paste(b"a\r\nb\nc\rd", false), b"a\rb\rc\rd");
        assert_eq!(paste(b"\n\n", false), b"\r\r");
        assert_eq!(paste(b"\r\r\n", false), b"\r\r");
        assert_eq!(paste(b"\x00\xfe", false), b"\x00\xfe");
    }

    #[test]
    fn focus_and_alternate_scroll() {
        let mut out = Vec::new();
        assert!(!encode_focus(true, &Modes::default(), &mut out));
        assert!(encode_focus(
            false,
            &Modes {
                focus_events: true,
                ..Modes::default()
            },
            &mut out
        ));
        assert_eq!(out, b"\x1b[O");

        let alt = Modes {
            alt_screen: true,
            alternate_scroll: true,
            ..Modes::default()
        };
        let mut out = Vec::new();
        assert!(encode_alternate_scroll(2, &alt, &mut out));
        assert_eq!(out, b"\x1b[A\x1b[A");
        let mut out = Vec::new();
        assert!(encode_alternate_scroll(
            -1,
            &Modes {
                app_cursor: true,
                ..alt
            },
            &mut out
        ));
        assert_eq!(out, b"\x1bOB");
        let mut out = Vec::new();
        assert!(!encode_alternate_scroll(
            1,
            &Modes { mouse: true, ..alt },
            &mut out
        ));
        assert!(!encode_alternate_scroll(
            1,
            &Modes {
                alt_screen: false,
                ..alt
            },
            &mut out
        ));
        assert!(!encode_alternate_scroll(0, &alt, &mut out));
        assert!(out.is_empty());
    }

    #[test]
    fn push_num_values() {
        let mut out = Vec::new();
        for n in [0u32, 7, 10, 57441, u32::MAX] {
            out.clear();
            push_num(&mut out, n);
            assert_eq!(out, n.to_string().as_bytes());
        }
    }
}
