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
