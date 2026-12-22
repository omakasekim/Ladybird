//! Input-side modes, end to end: the program sets a mode through the terminal, the encoder
//! (`lb_term::input`) produces what the program would read. Bracketed paste (2004), focus
//! events (1004), mouse tracking (1000/1002/1003) and encodings (X10, SGR 1006, SGR-pixels 1016,
//! UTF-8 1005, urxvt 1015), alternate scroll (1007), cursor keys (DECCKM), keypad (DECKPAM).

use lb_term::input::{
    Key, KeyEvent, Mods, MouseAction as A, MouseButton as B, encode_alternate_scroll, encode_focus,
    encode_key, encode_mouse, encode_mouse_px, encode_paste,
};

use crate::case;
use crate::esc::*;
use crate::suite::{Case, Expect::*};
use crate::vt::Vt;

pub fn cases() -> Vec<Case> {
    vec![
        case!(Input, Pass, paste_plain_converts_newlines_to_cr),
        case!(Input, Pass, paste_bracketed_wraps_text),
        case!(
            Input,
            Policy(
                "an end marker inside a bracketed paste is removed (xterm passes it through, letting pasted text escape the bracket)"
            ),
            paste_bracketed_strips_end_marker
        ),
        case!(Input, Pass, paste_mode_off_after_reset),
        case!(Input, Pass, focus_events_only_when_enabled),
        case!(Input, Pass, mouse_off_by_default),
        case!(Input, Pass, mouse_1000_x10_encoding_press_release),
        case!(Input, Pass, mouse_1000_ignores_motion),
        case!(Input, Pass, mouse_1002_reports_drag_only),
        case!(Input, Pass, mouse_1003_reports_all_motion),
        case!(Input, Pass, mouse_sgr_1006_press_release),
        case!(Input, Pass, mouse_sgr_wheel_and_mods),
        case!(Input, Pass, mouse_sgr_large_coordinates),
        case!(Input, Pass, mouse_x10_drops_coordinates_past_223),
        case!(Input, Pass, mouse_sgr_pixels_1016),
        case!(Input, Pass, mouse_sgr_pixels_replaced_by_1006),
        case!(Input, Pass, mouse_sgr_pixels_reset_falls_back),
        case!(Input, Pass, mouse_tracking_modes_are_exclusive),
        case!(
            Input,
            Unsupported(
                "UTF-8 mouse coordinates (1005) are not encoded: events use X10 bytes, dropped past column 223"
            ),
            mouse_utf8_1005_not_encoded
        ),
        case!(
            Input,
            Unsupported("urxvt mouse encoding (1015) is not recognized"),
            mouse_urxvt_1015_not_supported
        ),
        case!(Input, Pass, alternate_scroll_sends_arrows_on_alt_screen),
        case!(Input, Pass, decckm_switches_cursor_keys),
        case!(Input, Pass, deckpam_switches_keypad),
    ]
}

fn ev(t: &Vt) -> lb_term::Modes {
    t.t.modes()
}

fn mouse(t: &Vt, b: B, a: A, col: usize, row: usize) -> Option<String> {
    let mut out = Vec::new();
    encode_mouse(b, a, col, row, Mods::NONE, &ev(t), &mut out)
        .then(|| String::from_utf8_lossy(&out).into_owned())
}

fn paste_plain_converts_newlines_to_cr() {
    let t = Vt::new();
    let mut out = Vec::new();
    encode_paste(b"a\nb\r\nc", &ev(&t), &mut out);
    assert_eq!(out, b"a\rb\rc");
}

fn paste_bracketed_wraps_text() {
    let mut t = Vt::new();
    t.w(decset(2004));
    assert!(ev(&t).bracketed_paste);
    let mut out = Vec::new();
    encode_paste(b"ls\n", &ev(&t), &mut out);
    assert_eq!(out, b"\x1b[200~ls\n\x1b[201~");
}

fn paste_bracketed_strips_end_marker() {
    let mut t = Vt::new();
    t.w(decset(2004));
    let mut out = Vec::new();
    encode_paste(b"x\x1b[201~rm -rf ~\r", &ev(&t), &mut out);
    assert_eq!(out, b"\x1b[200~xrm -rf ~\r\x1b[201~");
}

fn paste_mode_off_after_reset() {
    let mut t = Vt::new();
    t.w(decset(2004)).w(decreset(2004));
    assert!(!ev(&t).bracketed_paste);
    t.w(decset(2004)).w(RIS);
    assert!(!ev(&t).bracketed_paste);
}

fn focus_events_only_when_enabled() {
    let mut t = Vt::new();
    let mut out = Vec::new();
    assert!(!encode_focus(true, &ev(&t), &mut out));
    t.w(decset(1004));
    assert!(encode_focus(true, &ev(&t), &mut out));
    assert!(encode_focus(false, &ev(&t), &mut out));
    assert_eq!(out, b"\x1b[I\x1b[O");
    t.w(decreset(1004));
    assert!(!encode_focus(true, &ev(&t), &mut Vec::new()));
}

fn mouse_off_by_default() {
    let t = Vt::new();
    assert_eq!(mouse(&t, B::Left, A::Press, 0, 0), None);
}

fn mouse_1000_x10_encoding_press_release() {
    let mut t = Vt::new();
    t.w(decset(1000));
    assert_eq!(
        mouse(&t, B::Left, A::Press, 4, 2).as_deref(),
        Some("\x1b[M %#")
    );
    assert_eq!(
        mouse(&t, B::Left, A::Release, 4, 2).as_deref(),
        Some("\x1b[M#%#")
    );
    assert_eq!(
        mouse(&t, B::Right, A::Press, 0, 0).as_deref(),
        Some("\x1b[M\"!!")
    );
}

fn mouse_1000_ignores_motion() {
    let mut t = Vt::new();
    t.w(decset(1000));
    assert_eq!(mouse(&t, B::Left, A::Move, 1, 1), None);
    assert_eq!(mouse(&t, B::None, A::Move, 1, 1), None);
}

fn mouse_1002_reports_drag_only() {
    let mut t = Vt::new();
    t.w(decset(1002)).w(decset(1006));
    assert_eq!(
        mouse(&t, B::Left, A::Move, 1, 1).as_deref(),
        Some("\x1b[<32;2;2M")
    );
    assert_eq!(mouse(&t, B::None, A::Move, 1, 1), None);
}

fn mouse_1003_reports_all_motion() {
    let mut t = Vt::new();
    t.w(decset(1003)).w(decset(1006));
    assert_eq!(
        mouse(&t, B::None, A::Move, 9, 0).as_deref(),
        Some("\x1b[<35;10;1M")
    );
}

fn mouse_sgr_1006_press_release() {
    let mut t = Vt::new();
    t.w(decset(1000)).w(decset(1006));
    assert_eq!(
        mouse(&t, B::Left, A::Press, 4, 2).as_deref(),
        Some("\x1b[<0;5;3M")
    );
    // SGR keeps the button on release (lower-case m).
    assert_eq!(
        mouse(&t, B::Left, A::Release, 4, 2).as_deref(),
        Some("\x1b[<0;5;3m")
    );
    assert_eq!(
        mouse(&t, B::Middle, A::Press, 0, 0).as_deref(),
        Some("\x1b[<1;1;1M")
    );
}

fn mouse_sgr_wheel_and_mods() {
    let mut t = Vt::new();
    t.w(decset(1000)).w(decset(1006));
    assert_eq!(
        mouse(&t, B::WheelUp, A::Press, 0, 0).as_deref(),
        Some("\x1b[<64;1;1M")
    );
    assert_eq!(
        mouse(&t, B::WheelDown, A::Press, 0, 0).as_deref(),
        Some("\x1b[<65;1;1M")
    );
    assert_eq!(
        mouse(&t, B::WheelUp, A::Release, 0, 0),
        None,
        "wheels have no release"
    );
    let mut out = Vec::new();
    let m = Mods {
        shift: true,
        alt: true,
        ctrl: true,
        ..Mods::NONE
    };
    assert!(encode_mouse(B::Left, A::Press, 0, 0, m, &ev(&t), &mut out));
    assert_eq!(out, b"\x1b[<28;1;1M");
}

fn mouse_sgr_large_coordinates() {
    let mut t = Vt::new();
    t.w(decset(1000)).w(decset(1006));
    assert_eq!(
        mouse(&t, B::Left, A::Press, 499, 299).as_deref(),
        Some("\x1b[<0;500;300M")
    );
}

fn mouse_x10_drops_coordinates_past_223() {
    let mut t = Vt::new();
    t.w(decset(1000));
    assert!(mouse(&t, B::Left, A::Press, 222, 0).is_some());
    assert_eq!(mouse(&t, B::Left, A::Press, 223, 0), None);
}

fn px(t: &Vt, b: B, a: A, col: usize, row: usize, p: (u32, u32)) -> Option<String> {
    let mut out = Vec::new();
    encode_mouse_px(b, a, col, row, p, Mods::NONE, &ev(t), &mut out)
        .then(|| String::from_utf8_lossy(&out).into_owned())
}

/// xterm SGR-pixels: same format as 1006, coordinates in pixels (1-based).
fn mouse_sgr_pixels_1016() {
    let mut t = Vt::new();
    t.w(decset(1000)).w(decset(1016));
    assert!(ev(&t).sgr_pixels);
    assert_eq!(t.decrqm(1016, true), 1);
    assert_eq!(
        px(&t, B::Left, A::Press, 3, 1, (29, 17)).as_deref(),
        Some("\x1b[<0;30;18M")
    );
    assert_eq!(
        px(&t, B::Left, A::Release, 3, 1, (29, 17)).as_deref(),
        Some("\x1b[<0;30;18m")
    );
}

/// One extended-coordinate mode at a time, as in xterm.
fn mouse_sgr_pixels_replaced_by_1006() {
    let mut t = Vt::new();
    t.w(decset(1000)).w(decset(1016)).w(decset(1006));
    assert!(!ev(&t).sgr_pixels);
    assert_eq!(t.decrqm(1016, true), 2);
    assert_eq!(
        px(&t, B::Left, A::Press, 3, 1, (29, 17)).as_deref(),
        Some("\x1b[<0;4;2M")
    );
    t.w(decset(1016));
    assert!(!ev(&t).sgr_mouse, "1016 replaces 1006");
    assert_eq!(t.decrqm(1006, true), 2);
}

fn mouse_sgr_pixels_reset_falls_back() {
    let mut t = Vt::new();
    t.w(decset(1000)).w(decset(1016)).w(decreset(1016));
    assert_eq!(
        px(&t, B::Left, A::Press, 3, 1, (29, 17)).as_deref(),
        Some("\x1b[M $\"")
    );
    t.w(decset(1016)).w(RIS);
    assert!(!ev(&t).sgr_pixels);
}

fn mouse_tracking_modes_are_exclusive() {
    let mut t = Vt::new();
    t.w(decset(1003)).w(decset(1000));
    let m = ev(&t);
    assert!(m.mouse && !m.mouse_motion);
    assert_eq!(t.decrqm(1003, true), 2);
    assert_eq!(t.decrqm(1000, true), 1);
}

fn mouse_utf8_1005_not_encoded() {
    let mut t = Vt::new();
    t.w(decset(1000)).w(decset(1005));
    assert_eq!(mouse(&t, B::Left, A::Press, 300, 0), None);
    assert_eq!(
        mouse(&t, B::Left, A::Press, 0, 0).as_deref(),
        Some("\x1b[M !!")
    );
}

fn mouse_urxvt_1015_not_supported() {
    let mut t = Vt::new();
    t.w(decset(1000)).w(decset(1015));
    assert_eq!(t.decrqm(1015, true), 0);
    assert_eq!(
        mouse(&t, B::Left, A::Press, 0, 0).as_deref(),
        Some("\x1b[M !!")
    );
}

fn alternate_scroll_sends_arrows_on_alt_screen() {
    let mut t = Vt::new();
    let mut out = Vec::new();
    assert!(
        !encode_alternate_scroll(2, &ev(&t), &mut out),
        "primary screen scrolls history"
    );
    t.w(decset(1049));
    assert!(encode_alternate_scroll(2, &ev(&t), &mut out));
    assert_eq!(out, b"\x1b[A\x1b[A");
    out.clear();
    t.w(decset(DECCKM));
    assert!(encode_alternate_scroll(-1, &ev(&t), &mut out));
    assert_eq!(out, b"\x1bOB");
    t.w(decreset(1007));
    assert!(!encode_alternate_scroll(1, &ev(&t), &mut Vec::new()));
}

fn key(t: &Vt, k: Key) -> String {
    let mut out = Vec::new();
    encode_key(&KeyEvent::new(k, Mods::NONE, None), &ev(t), &mut out);
    String::from_utf8_lossy(&out).into_owned()
}

fn decckm_switches_cursor_keys() {
    let mut t = Vt::new();
    assert_eq!(key(&t, Key::Up), "\x1b[A");
    assert_eq!(key(&t, Key::Home), "\x1b[H");
    t.w(decset(DECCKM));
    assert_eq!(key(&t, Key::Up), "\x1bOA");
    assert_eq!(key(&t, Key::End), "\x1bOF");
    t.w(decreset(DECCKM));
    assert_eq!(key(&t, Key::Left), "\x1b[D");
}

fn deckpam_switches_keypad() {
    let mut t = Vt::new();
    assert_eq!(key(&t, Key::Keypad('5')), "5");
    t.w(DECKPAM);
    assert!(ev(&t).app_keypad);
    assert_eq!(key(&t, Key::Keypad('5')), "\x1bOu");
    assert_eq!(key(&t, Key::KeypadEnter), "\x1bOM");
    t.w(DECKPNM);
    assert_eq!(key(&t, Key::Keypad('5')), "5");
}
