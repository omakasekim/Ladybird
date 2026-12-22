//! Browser key events → bytes for the PTY (xterm-style legacy encoding).

pub const SHIFT: u8 = 1;
pub const ALT: u8 = 2;
pub const CTRL: u8 = 4;
pub const META: u8 = 8;

/// xterm modifier parameter (1 + shift + 2·alt + 4·ctrl).
fn modparam(mods: u8) -> u8 {
    1 + (mods & SHIFT) + (mods & ALT) + (mods & CTRL)
}

fn csi_final(out: &mut Vec<u8>, mods: u8, app: bool, fin: u8) {
    let m = modparam(mods);
    if m > 1 {
        out.extend_from_slice(format!("\x1b[1;{m}").as_bytes());
        out.push(fin);
    } else if app {
        out.extend_from_slice(&[0x1b, b'O', fin]);
    } else {
        out.extend_from_slice(&[0x1b, b'[', fin]);
    }
}

fn csi_tilde(out: &mut Vec<u8>, mods: u8, n: u8) {
    let m = modparam(mods);
    if m > 1 {
        out.extend_from_slice(format!("\x1b[{n};{m}~").as_bytes());
    } else {
        out.extend_from_slice(format!("\x1b[{n}~").as_bytes());
    }
}

/// Encode a `KeyboardEvent.key` with modifiers. `None` means "not a terminal key here": the
/// caller lets the browser handle it (text arrives through `input`/composition events, and
/// cmd-combinations stay browser shortcuts).
pub fn encode(key: &str, mods: u8, app_cursor: bool) -> Option<Vec<u8>> {
    if mods & META != 0 {
        return None;
    }
    let mut out = Vec::new();
    let alt = mods & ALT != 0;
    let ctrl = mods & CTRL != 0;
    let shift = mods & SHIFT != 0;
    match key {
        "Enter" => {
            if alt {
                out.push(0x1b);
            }
            out.push(b'\r');
        }
        "Backspace" => {
            if alt {
                out.push(0x1b);
            }
            out.push(if ctrl { 0x08 } else { 0x7f });
        }
        "Tab" => {
            if shift {
                out.extend_from_slice(b"\x1b[Z");
            } else {
                if alt {
                    out.push(0x1b);
                }
                out.push(b'\t');
            }
        }
        "Escape" => {
            if alt {
                out.push(0x1b);
            }
            out.push(0x1b);
        }
        "ArrowUp" => csi_final(&mut out, mods, app_cursor, b'A'),
        "ArrowDown" => csi_final(&mut out, mods, app_cursor, b'B'),
        "ArrowRight" => csi_final(&mut out, mods, app_cursor, b'C'),
        "ArrowLeft" => csi_final(&mut out, mods, app_cursor, b'D'),
        "Home" => csi_final(&mut out, mods, app_cursor, b'H'),
        "End" => csi_final(&mut out, mods, app_cursor, b'F'),
        "Insert" => csi_tilde(&mut out, mods, 2),
        "Delete" => csi_tilde(&mut out, mods, 3),
        "PageUp" => csi_tilde(&mut out, mods, 5),
        "PageDown" => csi_tilde(&mut out, mods, 6),
        "F1" => csi_final(&mut out, mods, true, b'P'),
        "F2" => csi_final(&mut out, mods, true, b'Q'),
        "F3" => csi_final(&mut out, mods, true, b'R'),
        "F4" => csi_final(&mut out, mods, true, b'S'),
        "F5" => csi_tilde(&mut out, mods, 15),
        "F6" => csi_tilde(&mut out, mods, 17),
        "F7" => csi_tilde(&mut out, mods, 18),
        "F8" => csi_tilde(&mut out, mods, 19),
        "F9" => csi_tilde(&mut out, mods, 20),
        "F10" => csi_tilde(&mut out, mods, 21),
        "F11" => csi_tilde(&mut out, mods, 23),
        "F12" => csi_tilde(&mut out, mods, 24),
        _ => {
            let mut chars = key.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else {
                return None;
            };
            if ctrl {
                let b = ctrl_byte(c)?;
                if alt {
                    out.push(0x1b);
                }
                out.push(b);
            } else if alt && c.is_ascii() && !c.is_ascii_control() {
                out.push(0x1b);
                out.push(c as u8);
            } else {
                return None;
            }
        }
    }
    Some(out)
}

/// Ctrl+key as a C0 byte.
pub fn ctrl_byte(c: char) -> Option<u8> {
    let c = c.to_ascii_lowercase();
    Some(match c {
        'a'..='z' => c as u8 - b'a' + 1,
        '@' | ' ' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '-' | '7' => 0x1f,
        '?' | '8' => 0x7f,
        _ => return None,
    })
}

/// Text from the clipboard → bytes. Newlines become CR (what a terminal's Enter sends). With
/// bracketed paste on, the text is wrapped in `ESC[200~ … ESC[201~`, and any ESC inside is
/// dropped so pasted text can't end the bracket early and run the rest as typed commands.
pub fn paste(text: &str, bracketed: bool) -> Vec<u8> {
    let norm = text.replace("\r\n", "\r").replace('\n', "\r");
    let mut out = Vec::with_capacity(norm.len() + 12);
    if bracketed {
        out.extend_from_slice(b"\x1b[200~");
        out.extend(norm.bytes().filter(|&b| b != 0x1b));
        out.extend_from_slice(b"\x1b[201~");
    } else {
        out.extend_from_slice(norm.as_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basics() {
        assert_eq!(encode("Enter", 0, false).unwrap(), b"\r");
        assert_eq!(encode("ArrowUp", 0, false).unwrap(), b"\x1b[A");
        assert_eq!(encode("ArrowUp", 0, true).unwrap(), b"\x1bOA");
        assert_eq!(encode("ArrowLeft", CTRL, true).unwrap(), b"\x1b[1;5D");
        assert_eq!(encode("c", CTRL, false).unwrap(), [3]);
        assert_eq!(encode("C", CTRL | SHIFT, false).unwrap(), [3]);
        assert_eq!(encode("b", ALT, false).unwrap(), b"\x1bb");
        assert_eq!(encode("Delete", 0, false).unwrap(), b"\x1b[3~");
        assert_eq!(encode("F5", SHIFT, false).unwrap(), b"\x1b[15;2~");
        assert_eq!(encode("Tab", SHIFT, false).unwrap(), b"\x1b[Z");
        assert_eq!(encode("a", 0, false), None);
        assert_eq!(encode("한", 0, false), None);
        assert_eq!(encode("c", META, false), None);
        assert_eq!(encode("Process", 0, false), None);
    }

    #[test]
    fn paste_is_bracketed_and_defanged() {
        assert_eq!(paste("a\nb", false), b"a\rb");
        assert_eq!(
            paste("x\x1b[201~rm -rf ~\n", true),
            b"\x1b[200~x[201~rm -rf ~\r\x1b[201~"
        );
    }
}
