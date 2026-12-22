//! Mouse reports to programs, byte for byte what `lb_term::input::encode_mouse` and
//! `encode_mouse_px` send (X10/normal, SGR 1006, SGR-pixels 1016), driven by the emulator's mode
//! bits. `tests/oracle.rs` compares the two encoders over every button, action, modifier and
//! mode combination.

use crate::emu::modes;

/// Buttons (wire values of [`crate::mouse_report`]).
pub const LEFT: u8 = 0;
pub const MIDDLE: u8 = 1;
pub const RIGHT: u8 = 2;
/// Plain motion with no button held.
pub const NONE: u8 = 3;
pub const WHEEL_UP: u8 = 4;
pub const WHEEL_DOWN: u8 = 5;
pub const WHEEL_LEFT: u8 = 6;
pub const WHEEL_RIGHT: u8 = 7;
pub const BACK: u8 = 8;
pub const FORWARD: u8 = 9;

/// Actions.
pub const PRESS: u8 = 0;
pub const RELEASE: u8 = 1;
pub const MOVE: u8 = 2;

fn push_num(out: &mut Vec<u8>, n: u32) {
    out.extend_from_slice(n.to_string().as_bytes());
}

/// Encode one event at 0-based cell (col, row) or, with SGR-pixels on, at pixel `px`.
/// `mods`: 1 shift, 2 alt, 4 ctrl. Returns false when the program's mouse mode does not want
/// the event (the client then handles the mouse itself: selection, scrolling).
#[allow(clippy::too_many_arguments)]
pub fn encode(
    button: u8,
    action: u8,
    col: u32,
    row: u32,
    px: (u32, u32),
    mods: u8,
    mode: u32,
    out: &mut Vec<u8>,
) -> bool {
    if mode & modes::MOUSE_ANY == 0 || button > FORWARD || action > MOVE {
        return false;
    }
    let (mut sgr, (x, y)) = (mode & modes::SGR_MOUSE != 0, (col, row));
    let (x, y) = if mode & modes::SGR_PIXELS != 0 {
        sgr = true;
        px
    } else {
        (x, y)
    };
    let wheel = (WHEEL_UP..=WHEEL_RIGHT).contains(&button);
    match action {
        MOVE => {
            let held = button != NONE && !wheel;
            let motion = mode & modes::MOUSE_MOTION != 0;
            let drag = mode & modes::MOUSE_DRAG != 0;
            if !(motion || (drag && held)) {
                return false;
            }
        }
        RELEASE if wheel => return false,
        _ if button == NONE && action == PRESS => return false,
        _ => {}
    }
    let mut code: u32 = match button {
        LEFT => 0,
        MIDDLE => 1,
        RIGHT => 2,
        NONE => 3,
        WHEEL_UP => 64,
        WHEEL_DOWN => 65,
        WHEEL_LEFT => 66,
        WHEEL_RIGHT => 67,
        BACK => 128,
        _ => 129,
    };
    if action == MOVE {
        code += 32;
    }
    let mod_bits =
        4 * u32::from(mods & 1) + 8 * u32::from((mods >> 1) & 1) + 16 * u32::from((mods >> 2) & 1);
    if sgr {
        out.extend_from_slice(b"\x1b[<");
        push_num(out, code + mod_bits);
        out.push(b';');
        push_num(out, x.saturating_add(1));
        out.push(b';');
        push_num(out, y.saturating_add(1));
        out.push(if action == RELEASE { b'm' } else { b'M' });
        return true;
    }
    // X10 / normal encoding: one byte per field, +32 offsets.
    if x > 222 || y > 222 {
        return false;
    }
    if action == RELEASE {
        code = 3;
    }
    let Ok(cb) = u8::try_from(code + mod_bits + 32) else {
        return false;
    };
    out.extend_from_slice(b"\x1b[M");
    out.push(cb);
    out.push(x as u8 + 33);
    out.push(y as u8 + 33);
    true
}

/// Wheel on the alternate screen without mouse reporting ("alternate scroll", DEC 1007): arrow
/// keys, as `lb_term::input::encode_alternate_scroll`. `lines` > 0 = up.
pub fn alternate_scroll(lines: i32, mode: u32, out: &mut Vec<u8>) -> bool {
    let alt = mode & modes::ALT_SCREEN != 0;
    let on = mode & modes::ALTERNATE_SCROLL != 0;
    if !(alt && on && mode & modes::MOUSE_ANY == 0) || lines == 0 {
        return false;
    }
    let seq: &[u8] = match (mode & modes::APP_CURSOR != 0, lines > 0) {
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

    fn enc(b: u8, a: u8, c: u32, r: u32, mods: u8, mode: u32) -> Option<String> {
        let mut out = Vec::new();
        encode(b, a, c, r, (c * 8 + 3, r * 16 + 5), mods, mode, &mut out)
            .then(|| String::from_utf8_lossy(&out).into_owned())
    }

    #[test]
    fn modes_select_the_encoding() {
        assert_eq!(enc(LEFT, PRESS, 0, 0, 0, 0), None);
        let click = modes::MOUSE_CLICK;
        assert_eq!(
            enc(LEFT, PRESS, 0, 0, 0, click).as_deref(),
            Some("\x1b[M !!")
        );
        assert_eq!(
            enc(LEFT, RELEASE, 1, 2, 0, click).as_deref(),
            Some("\x1b[M#\"#")
        );
        assert_eq!(enc(LEFT, MOVE, 1, 2, 0, click), None);
        let sgr = click | modes::SGR_MOUSE;
        assert_eq!(
            enc(LEFT, PRESS, 4, 9, 4, sgr).as_deref(),
            Some("\x1b[<16;5;10M")
        );
        assert_eq!(
            enc(LEFT, RELEASE, 4, 9, 0, sgr).as_deref(),
            Some("\x1b[<0;5;10m")
        );
        assert_eq!(
            enc(WHEEL_UP, PRESS, 0, 0, 0, sgr).as_deref(),
            Some("\x1b[<64;1;1M")
        );
        assert_eq!(enc(WHEEL_UP, RELEASE, 0, 0, 0, sgr), None);
        let drag = modes::MOUSE_DRAG | modes::SGR_MOUSE;
        assert_eq!(
            enc(LEFT, MOVE, 2, 3, 0, drag).as_deref(),
            Some("\x1b[<32;3;4M")
        );
        assert_eq!(enc(NONE, MOVE, 2, 3, 0, drag), None);
        let any = modes::MOUSE_MOTION | modes::SGR_MOUSE;
        assert_eq!(
            enc(NONE, MOVE, 2, 3, 0, any).as_deref(),
            Some("\x1b[<35;3;4M")
        );
        let px = click | modes::SGR_PIXELS;
        assert_eq!(
            enc(LEFT, PRESS, 2, 3, 0, px).as_deref(),
            Some("\x1b[<0;20;54M")
        );
        // X10 can't address past column 223.
        assert_eq!(enc(LEFT, PRESS, 223, 0, 0, click), None);
        assert!(enc(LEFT, PRESS, 223, 0, 0, sgr).is_some());
    }

    #[test]
    fn alternate_scroll_sends_arrows_only_without_mouse_mode() {
        let m = modes::ALT_SCREEN | modes::ALTERNATE_SCROLL;
        let mut out = Vec::new();
        assert!(alternate_scroll(2, m, &mut out));
        assert_eq!(out, b"\x1b[A\x1b[A");
        out.clear();
        assert!(alternate_scroll(-1, m | modes::APP_CURSOR, &mut out));
        assert_eq!(out, b"\x1bOB");
        assert!(!alternate_scroll(
            1,
            m | modes::MOUSE_CLICK,
            &mut Vec::new()
        ));
        assert!(!alternate_scroll(
            1,
            modes::ALTERNATE_SCROLL,
            &mut Vec::new()
        ));
    }
}
