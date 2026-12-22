//! Property tests for `lb_term::input` (keys, mouse, focus, paste encoders).

use lb_term::Modes;
use lb_term::input::{
    Key, KeyAction, KeyEvent, Mods, MouseAction, MouseButton, encode_focus, encode_key,
    encode_mouse, encode_paste,
};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::test_runner::RngSeed;

fn cfg() -> ProptestConfig {
    ProptestConfig {
        cases: 2000,
        failure_persistence: None,
        rng_seed: RngSeed::Fixed(0x1a07_b00b_c0de_f00d),
        ..ProptestConfig::default()
    }
}

fn arb_mods() -> impl Strategy<Value = Mods> {
    (
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
    )
        .prop_map(|(shift, alt, ctrl, super_, caps_lock, num_lock)| Mods {
            shift,
            alt,
            ctrl,
            super_,
            caps_lock,
            num_lock,
        })
}

fn arb_keypad_char() -> impl Strategy<Value = char> {
    prop_oneof![
        any::<char>(),
        prop::sample::select(vec![
            '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '.', '/', '*', '-', '+', '=', ',',
        ]),
    ]
}

fn arb_key() -> impl Strategy<Value = Key> {
    prop_oneof![
        4 => any::<char>().prop_map(Key::Char),
        1 => (0u8..=48).prop_map(Key::F),
        1 => any::<u8>().prop_map(Key::F),
        1 => arb_keypad_char().prop_map(Key::Keypad),
        4 => prop::sample::select(vec![
            Key::Enter,
            Key::Tab,
            Key::Backspace,
            Key::Escape,
            Key::Space,
            Key::Up,
            Key::Down,
            Key::Left,
            Key::Right,
            Key::Home,
            Key::End,
            Key::PageUp,
            Key::PageDown,
            Key::Insert,
            Key::Delete,
            Key::KeypadEnter,
            Key::CapsLock,
            Key::ScrollLock,
            Key::NumLock,
            Key::PrintScreen,
            Key::Pause,
            Key::Menu,
            Key::LeftShift,
            Key::LeftControl,
            Key::LeftAlt,
            Key::LeftSuper,
            Key::RightShift,
            Key::RightControl,
            Key::RightAlt,
            Key::RightSuper,
        ]),
    ]
}

fn arb_action() -> impl Strategy<Value = KeyAction> {
    prop::sample::select(vec![
        KeyAction::Press,
        KeyAction::Repeat,
        KeyAction::Release,
    ])
}

fn arb_text() -> impl Strategy<Value = Option<String>> {
    prop_oneof![
        2 => Just(None),
        2 => vec(any::<char>(), 0..=6).prop_map(|cs| Some(cs.into_iter().collect())),
        1 => prop::sample::select(vec![
            "", "a", "A", "é", "한", "@", "^", "_", "?", "\x00", "\x01", "\r", "\n", "\x1b",
            "a\nb", " \t",
        ])
        .prop_map(|s| Some(s.to_owned())),
    ]
}

fn arb_modes() -> impl Strategy<Value = Modes> {
    (
        (
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
        ),
        (
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
            0u8..=31,
            0u8..=2,
        ),
    )
        .prop_map(
            |(
                (
                    app_cursor,
                    app_keypad,
                    bracketed_paste,
                    focus_events,
                    alt_screen,
                    alternate_scroll,
                ),
                (
                    mouse,
                    mouse_motion,
                    mouse_drag,
                    sgr_mouse,
                    line_wrap,
                    kitty_flags,
                    modify_other_keys,
                ),
            )| Modes {
                app_cursor,
                app_keypad,
                bracketed_paste,
                focus_events,
                alt_screen,
                alternate_scroll,
                mouse,
                mouse_motion,
                mouse_drag,
                sgr_mouse,
                line_wrap,
                kitty_flags,
                modify_other_keys,
                sgr_pixels: false,
            },
        )
}

fn arb_mouse_button() -> impl Strategy<Value = MouseButton> {
    prop::sample::select(vec![
        MouseButton::Left,
        MouseButton::Middle,
        MouseButton::Right,
        MouseButton::None,
        MouseButton::WheelUp,
        MouseButton::WheelDown,
        MouseButton::WheelLeft,
        MouseButton::WheelRight,
        MouseButton::Back,
        MouseButton::Forward,
    ])
}

fn arb_mouse_action() -> impl Strategy<Value = MouseAction> {
    prop::sample::select(vec![
        MouseAction::Press,
        MouseAction::Release,
        MouseAction::Move,
    ])
}

fn arb_mouse_coord() -> impl Strategy<Value = usize> {
    prop_oneof![
        3 => 0usize..=250,
        1 => prop::sample::select(vec![
            0,
            1,
            221,
            222,
            223,
            224,
            u16::MAX as usize,
            u32::MAX as usize,
            (u32::MAX as usize).saturating_add(1),
            usize::MAX,
        ]),
        1 => any::<usize>(),
    ]
}

fn arb_paste_fragments() -> impl Strategy<Value = Vec<u8>> {
    let frag = prop_oneof![
        3 => prop::sample::select(vec![
            b"\x1b".as_slice(),
            b"[".as_slice(),
            b"20".as_slice(),
            b"1~".as_slice(),
            b"0~".as_slice(),
            b"2".as_slice(),
            b"0".as_slice(),
            b"1".as_slice(),
            b"~".as_slice(),
            b"\x1b[201~".as_slice(),
            b"\x1b[200~".as_slice(),
        ])
        .prop_map(<[u8]>::to_vec),
        1 => vec(any::<u8>(), 0..=4),
    ];
    vec(frag, 0..=32).prop_map(|parts| parts.into_iter().flatten().collect())
}

fn arb_paste_input() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        1 => vec(any::<u8>(), 0..=128),
        1 => arb_paste_fragments(),
    ]
}

/// Expected `Mods::param()` value for a kitty Press event (modifier keys include their own bit).
fn expected_kitty_press_mod_param(key: Key, mut mods: Mods) -> u32 {
    match key {
        Key::LeftShift | Key::RightShift => mods.shift = true,
        Key::LeftControl | Key::RightControl => mods.ctrl = true,
        Key::LeftAlt | Key::RightAlt => mods.alt = true,
        Key::LeftSuper | Key::RightSuper => mods.super_ = true,
        _ => {}
    }
    let expected = 1
        + u32::from(mods.shift)
        + 2 * u32::from(mods.alt)
        + 4 * u32::from(mods.ctrl)
        + 8 * u32::from(mods.super_)
        + 64 * u32::from(mods.caps_lock)
        + 128 * u32::from(mods.num_lock);
    debug_assert_eq!(expected, mods.param());
    expected
}

fn parse_u32_ascii(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(bytes).ok()?.parse::<u32>().ok()
}

fn parse_mod_param(field: &[u8]) -> Result<(Option<u32>, Option<u32>), String> {
    if field.is_empty() {
        return Ok((None, None));
    }
    let mut parts = field.split(|&b| b == b':');
    let mod_bytes = parts.next().unwrap_or_default();
    let event_bytes = parts.next();
    if parts.next().is_some() {
        return Err(format!("too many subfields in mod parameter: {field:?}"));
    }
    let mod_val = if mod_bytes.is_empty() {
        None
    } else {
        Some(
            parse_u32_ascii(mod_bytes)
                .ok_or_else(|| format!("invalid mod digits: {mod_bytes:?}"))?,
        )
    };
    let event_val = match event_bytes {
        None => None,
        Some(eb) => {
            Some(parse_u32_ascii(eb).ok_or_else(|| format!("invalid event digits: {eb:?}"))?)
        }
    };
    Ok((mod_val, event_val))
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn expected_plain_paste(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if input[i] == b'\r' && input.get(i + 1) == Some(&b'\n') {
            out.push(b'\r');
            i += 2;
        } else if input[i] == b'\n' {
            out.push(b'\r');
            i += 1;
        } else {
            out.push(input[i]);
            i += 1;
        }
    }
    out
}

proptest! {
    #![proptest_config(cfg())]

    // 1. encode_key never panics for any key/mods/action/text/shifted/base_layout and Modes.
    #[test]
    fn encode_key_never_panics(
        key in arb_key(),
        mods in arb_mods(),
        action in arb_action(),
        text in arb_text(),
        shifted in any::<Option<char>>(),
        base_layout in any::<Option<char>>(),
        modes in arb_modes(),
    ) {
        let ev = KeyEvent {
            key,
            mods,
            action,
            text: text.as_deref(),
            shifted,
            base_layout,
        };
        let mut out = Vec::new();
        let emitted = encode_key(&ev, &modes, &mut out);
        prop_assert_eq!(emitted, !out.is_empty());
    }

    // 2. Legacy mode (kitty_flags 0, mok 0): Press of Key::Char(c) with non-empty text Some(s)
    //    and no ctrl/alt/super emits exactly s's bytes.
    #[test]
    fn legacy_char_press_emits_text_bytes(
        c in any::<char>(),
        shift in any::<bool>(),
        caps_lock in any::<bool>(),
        num_lock in any::<bool>(),
        text_chars in vec(any::<char>(), 1..=8),
        shifted in any::<Option<char>>(),
        base_layout in any::<Option<char>>(),
        app_cursor in any::<bool>(),
        app_keypad in any::<bool>(),
    ) {
        let s: String = text_chars.into_iter().collect();
        let mods = Mods {
            shift,
            alt: false,
            ctrl: false,
            super_: false,
            caps_lock,
            num_lock,
        };
        let modes = Modes {
            app_cursor,
            app_keypad,
            kitty_flags: 0,
            modify_other_keys: 0,
            ..Modes::default()
        };
        let ev = KeyEvent {
            key: Key::Char(c),
            mods,
            action: KeyAction::Press,
            text: Some(&s),
            shifted,
            base_layout,
        };
        let mut out = Vec::new();
        let emitted = encode_key(&ev, &modes, &mut out);
        prop_assert!(emitted);
        prop_assert_eq!(out.as_slice(), s.as_bytes());
    }

    // 3. Kitty flag 8 (report all keys as escape codes): every non-empty Press output is a valid
    //    CSI ending in u, ~, or A/B/C/D/E/F/H/P/Q/R/S, with modifier parameter matching
    //    Mods::param() semantics when present (and absent only when param == 1).
    #[test]
    fn kitty_flag8_press_is_valid_csi_with_mod_param(
        key in arb_key(),
        mods in arb_mods(),
        text in arb_text(),
        shifted in any::<Option<char>>(),
        base_layout in any::<Option<char>>(),
        raw_flags in 0u8..=31,
        app_cursor in any::<bool>(),
        app_keypad in any::<bool>(),
        modify_other_keys in 0u8..=2,
    ) {
        let modes = Modes {
            kitty_flags: raw_flags | 8,
            app_cursor,
            app_keypad,
            modify_other_keys,
            ..Modes::default()
        };
        let ev = KeyEvent {
            key,
            mods,
            action: KeyAction::Press,
            text: text.as_deref(),
            shifted,
            base_layout,
        };
        let mut out = Vec::new();
        let emitted = encode_key(&ev, &modes, &mut out);
        prop_assert_eq!(emitted, !out.is_empty());
        if out.is_empty() {
            return Ok(());
        }

        prop_assert!(out.starts_with(b"\x1b["), "output did not start with ESC[: {:?}", out);
        let final_byte = *out.last().unwrap();
        prop_assert!(
            matches!(final_byte, b'u' | b'~' | b'A' | b'B' | b'C' | b'D' | b'E' | b'F' | b'H' | b'P' | b'Q' | b'R' | b'S'),
            "unexpected final byte {final_byte:?} in {out:?}"
        );

        let body = &out[2..out.len() - 1];
        prop_assert!(
            body.iter().all(|&b| b.is_ascii_digit() || b == b';' || b == b':'),
            "non-CSI parameter byte in {out:?}"
        );

        let params: Vec<&[u8]> = body.split(|&b| b == b';').collect();
        let expected_mod = expected_kitty_press_mod_param(key, mods);

        let (mod_param, event_param) = match final_byte {
            b'u' => {
                prop_assert!((1..=3).contains(&params.len()), "bad param count in {out:?}");
                prop_assert!(!params[0].is_empty(), "empty keycode in {out:?}");
                if params.len() >= 2 {
                    parse_mod_param(params[1]).map_err(TestCaseError::fail)?
                } else {
                    (None, None)
                }
            }
            b'~' => {
                prop_assert!((1..=2).contains(&params.len()), "bad param count in {out:?}");
                prop_assert!(parse_u32_ascii(params[0]).is_some(), "bad key number in {out:?}");
                if params.len() == 2 {
                    parse_mod_param(params[1]).map_err(TestCaseError::fail)?
                } else {
                    (None, None)
                }
            }
            _ => {
                if params.len() == 1 {
                    prop_assert!(params[0].is_empty(), "unexpected single param in {out:?}");
                    (None, None)
                } else {
                    prop_assert_eq!(params.len(), 2, "bad param count in {:?}", out);
                    prop_assert_eq!(params[0], b"1", "expected leading '1' in {:?}", out);
                    parse_mod_param(params[1]).map_err(TestCaseError::fail)?
                }
            }
        };

        if let Some(m) = mod_param {
            prop_assert_eq!(m, expected_mod, "mod param mismatch in {:?}", out);
        } else {
            prop_assert_eq!(expected_mod, 1, "modifier param omitted when expected {} in {:?}", expected_mod, out);
        }
        if let Some(e) = event_param {
            prop_assert_eq!(e, 1, "expected Press event type (1) in {:?}", out);
        }
    }

    // 4. Release events produce no output unless kitty flag 2 (report event types) is set;
    //    with flag 2, any release that produces output contains ":3".
    #[test]
    fn release_events_respect_kitty_flag2(
        key in arb_key(),
        mods in arb_mods(),
        text in arb_text(),
        shifted in any::<Option<char>>(),
        base_layout in any::<Option<char>>(),
        modes in arb_modes(),
    ) {
        let ev = KeyEvent {
            key,
            mods,
            action: KeyAction::Release,
            text: text.as_deref(),
            shifted,
            base_layout,
        };
        let mut out = Vec::new();
        let emitted = encode_key(&ev, &modes, &mut out);
        prop_assert_eq!(emitted, !out.is_empty());

        let report_events = modes.kitty_flags & 2 != 0;
        if !report_events {
            prop_assert!(!emitted, "release emitted without kitty flag 2: {:?} (modes={:?})", out, modes);
            prop_assert!(out.is_empty());
        } else if emitted {
            prop_assert!(
                contains_subslice(&out, b":3"),
                "release emitted without ':3': {:?} (modes={:?})",
                out,
                modes
            );
        }
    }

    // 5a. encode_paste with bracketed_paste wraps in ESC[200~ ... ESC[201~ and inner never
    //     contains ESC[201~.
    #[test]
    fn paste_bracketed_sanitizes_end_marker(
        input in arb_paste_input(),
        mut modes in arb_modes(),
    ) {
        modes.bracketed_paste = true;
        let mut out = Vec::new();
        encode_paste(&input, &modes, &mut out);

        const START: &[u8] = b"\x1b[200~";
        const END: &[u8] = b"\x1b[201~";
        prop_assert!(out.starts_with(START), "missing start marker in {out:?}");
        prop_assert!(out.ends_with(END), "missing end marker in {out:?}");
        prop_assert!(out.len() >= START.len() + END.len());

        let inner = &out[START.len()..out.len() - END.len()];
        prop_assert!(
            !contains_subslice(inner, END),
            "inner paste contains end marker: input={input:?}, inner={inner:?}"
        );
    }

    // 5b. encode_paste with bracketed_paste on fragment-heavy inputs specifically targeting
    //     re-formed ESC[201~ sequences.
    #[test]
    fn paste_bracketed_fragments_sanitize_end_marker(input in arb_paste_fragments()) {
        let modes = Modes {
            bracketed_paste: true,
            ..Modes::default()
        };
        let mut out = Vec::new();
        encode_paste(&input, &modes, &mut out);

        const START: &[u8] = b"\x1b[200~";
        const END: &[u8] = b"\x1b[201~";
        prop_assert!(out.starts_with(START));
        prop_assert!(out.ends_with(END));
        let inner = &out[START.len()..out.len() - END.len()];
        prop_assert!(!contains_subslice(inner, END));
    }

    // 5c. encode_paste without bracketed_paste matches documented behavior: CRLF and LF become CR,
    //     all other bytes are preserved verbatim.
    #[test]
    fn paste_plain_normalizes_newlines_only(
        input in vec(
            prop_oneof![
                3 => any::<u8>(),
                1 => prop::sample::select(vec![b'\r', b'\n']),
            ],
            0..=128,
        ),
        mut modes in arb_modes(),
    ) {
        modes.bracketed_paste = false;
        let mut out = Vec::new();
        encode_paste(&input, &modes, &mut out);
        prop_assert_eq!(out, expected_plain_paste(&input));
    }

    // 6. encode_mouse never panics, SGR matches ESC[<b;x;y(M|m), and X10 enforces byte-encodable
    //    coordinate bounds (col, row <= 222).
    #[test]
    fn encode_mouse_format_and_bounds(
        button in arb_mouse_button(),
        action in arb_mouse_action(),
        col in arb_mouse_coord(),
        row in arb_mouse_coord(),
        mods in arb_mods(),
        modes in arb_modes(),
    ) {
        let mut out = Vec::new();
        let emitted = encode_mouse(button, action, col, row, mods, &modes, &mut out);
        prop_assert_eq!(emitted, !out.is_empty());
        if !emitted {
            return Ok(());
        }

        prop_assert!(modes.mouse);
        if modes.sgr_mouse {
            prop_assert!(out.starts_with(b"\x1b[<"), "bad SGR prefix: {out:?}");
            let final_byte = *out.last().unwrap();
            let expected_final = if action == MouseAction::Release {
                b'm'
            } else {
                b'M'
            };
            prop_assert_eq!(final_byte, expected_final);
            let body = &out[3..out.len() - 1];
            let parts: Vec<&[u8]> = body.split(|&b| b == b';').collect();
            prop_assert_eq!(parts.len(), 3, "bad SGR field count: {:?}", out);
            let b = parse_u32_ascii(parts[0]).ok_or_else(|| TestCaseError::fail("bad SGR button"))?;
            let x = parse_u32_ascii(parts[1]).ok_or_else(|| TestCaseError::fail("bad SGR x"))?;
            let y = parse_u32_ascii(parts[2]).ok_or_else(|| TestCaseError::fail("bad SGR y"))?;
            let col32 = u32::try_from(col).map_err(|_| TestCaseError::fail("SGR emitted col > u32::MAX"))?;
            let row32 = u32::try_from(row).map_err(|_| TestCaseError::fail("SGR emitted row > u32::MAX"))?;
            prop_assert!(b < 256, "unexpectedly large SGR button value {b}");
            prop_assert_eq!(x, col32.saturating_add(1));
            prop_assert_eq!(y, row32.saturating_add(1));
        } else {
            prop_assert_eq!(out.len(), 6, "bad X10 length: {:?}", out);
            prop_assert_eq!(&out[..3], b"\x1b[M");
            prop_assert!(col <= 222, "X10 emitted col {col} > 222");
            prop_assert!(row <= 222, "X10 emitted row {row} > 222");
            prop_assert!(out[3] >= 32, "X10 cb {} < 32", out[3]);
            prop_assert_eq!(out[4], col as u8 + 33);
            prop_assert_eq!(out[5], row as u8 + 33);
        }
    }

    // 7. encode_focus emits ESC[I / ESC[O only when focus_events is on.
    #[test]
    fn encode_focus_respects_mode(focused in any::<bool>(), modes in arb_modes()) {
        let mut out = Vec::new();
        let emitted = encode_focus(focused, &modes, &mut out);
        if modes.focus_events {
            prop_assert!(emitted);
            let expected: &[u8] = if focused { b"\x1b[I" } else { b"\x1b[O" };
            prop_assert_eq!(out.as_slice(), expected);
        } else {
            prop_assert!(!emitted);
            prop_assert!(out.is_empty());
        }
    }
}
