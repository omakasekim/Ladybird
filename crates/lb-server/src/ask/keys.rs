//! What goes into a pane is not always somebody's answer. A terminal reports by itself that it got or lost
//! the focus, where the mouse is, and what it can do: whoever leaves the computer with a question on
//! the screen has not answered it. The arrows only move the mark in a menu.

/// What a piece of input means for a question that is on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Keys {
    /// The terminal said something by itself, or a key was let go.
    Report,
    /// Another choice may be marked now. Nothing is chosen.
    Steer,
    /// Anything else can be the answer.
    Type,
    /// `attention.answer` types it, for the question that it has just seen on the screen.
    Answer,
}

impl Keys {
    /// What `data` as a whole means: the strongest thing in it.
    ///
    /// ```
    /// use lb_server::ask::Keys;
    /// assert_eq!(Keys::of(b"\x1b[O"), Keys::Report);
    /// assert_eq!(Keys::of(b"\x1b[B\x1b[B"), Keys::Steer);
    /// assert_eq!(Keys::of(b"\x1b[B\r"), Keys::Type);
    /// ```
    pub fn of(data: &[u8]) -> Keys {
        let mut all = Keys::Report;
        let mut rest = data;
        while !rest.is_empty() && all != Keys::Type {
            let (one, len) = first(rest);
            all = all.max(one);
            rest = &rest[len.clamp(1, rest.len())..];
        }
        all
    }

    /// Whether Enter is pressed in `data`, plain or as the kitty keyboard protocol has it.
    ///
    /// ```
    /// use lb_server::ask::Keys;
    /// assert!(Keys::enter(b"\r") && Keys::enter(b"fix it\r") && Keys::enter(b"\x1b[13u"));
    /// assert!(!Keys::enter(b"\x1b[B") && !Keys::enter(b"13"));
    /// ```
    pub fn enter(data: &[u8]) -> bool {
        let coded = |w: &[u8]| w.starts_with(b"\x1b[13") && matches!(w[4], b'u' | b';');
        data.contains(&b'\r') || data.windows(5).any(coded)
    }
}

/// The first key or report of `data`, and how many bytes it has.
fn first(data: &[u8]) -> (Keys, usize) {
    match data {
        [0x1b, b'[', b'M', rest @ ..] => match rest {
            // The oldest form of mouse report: three bytes, each 32 too large.
            [button, _, _, ..] => (mouse(u32::from(*button).wrapping_sub(32)), 6),
            _ => (Keys::Type, data.len()),
        },
        [0x1b, b'[', rest @ ..] => match rest.iter().position(|b| (0x40..=0x7e).contains(b)) {
            Some(end) => (csi(&rest[..end], rest[end]), end + 3),
            None => (Keys::Type, data.len()),
        },
        [0x1b, b'O', key, ..] => (arrow(*key), 3),
        // The answers to questions about colours, names and abilities: OSC, DCS and APC.
        [0x1b, b']' | b'P' | b'_', rest @ ..] => {
            let end = rest
                .iter()
                .position(|b| *b == 0x07 || *b == 0x1b)
                .map(|i| if rest[i] == 0x07 { i + 1 } else { i + 2 });
            match end {
                Some(end) if end <= rest.len() => (Keys::Report, end + 2),
                _ => (Keys::Type, data.len()),
            }
        }
        _ => (Keys::Type, 1),
    }
}

fn arrow(key: u8) -> Keys {
    match key {
        b'A' | b'B' | b'C' | b'D' | b'H' | b'F' => Keys::Steer,
        _ => Keys::Type,
    }
}

/// A mouse report: bit 5 is a move, 64 to 67 are the wheel.
fn mouse(button: u32) -> Keys {
    let which = button & 0b1100_0011;
    match (which, button & 32 != 0) {
        // It moves with no button down.
        (3, true) => Keys::Report,
        (64..=67, _) => Keys::Steer,
        _ => Keys::Type,
    }
}

/// `ESC [ params end`.
fn csi(params: &[u8], end: u8) -> Keys {
    let text = std::str::from_utf8(params).unwrap_or("");
    let numbers = text.trim_start_matches(['<', '?', '>', '=']);
    // `1;5:3`: number, modifiers, and what happened to the key: 3 is that it was let go.
    let mut fields = numbers.split(';');
    let number = |f: Option<&str>| -> Option<u32> { f?.split(':').next()?.parse().ok() };
    let (one, two) = (fields.next(), fields.next());
    let up = two.is_some_and(|f| f.split(':').nth(1) == Some("3"));
    match end {
        b'I' | b'O' if params.is_empty() => Keys::Report,
        b'M' | b'm' if text.starts_with('<') => match (number(one), end) {
            (Some(b), b'M') => mouse(b),
            _ => Keys::Type,
        },
        b'M' if fields.next().is_some() => {
            number(one).map_or(Keys::Type, |b| mouse(b.wrapping_sub(32)))
        }
        // Where the cursor is. In the first row that looks like F3 with a modifier.
        b'R' => match (number(one), number(two)) {
            (Some(row), Some(_)) if row > 1 => Keys::Report,
            _ => Keys::Type,
        },
        // What the terminal is, its state, its modes and its size.
        b'c' | b'n' | b't' => Keys::Report,
        b'y' if params.ends_with(b"$") => Keys::Report,
        b'u' if text.starts_with('?') => Keys::Report,
        _ if up => Keys::Report,
        b'u' => match number(one) {
            // Caps Lock and its like, and Shift, Ctrl, Alt alone.
            Some(57_358..=57_360 | 57_441..=57_454) => Keys::Report,
            // The arrows, Home, End and the page keys of the number pad.
            Some(57_417..=57_424) => Keys::Steer,
            _ => Keys::Type,
        },
        // Home, End, Page Up, Page Down.
        b'~' if matches!(number(one), Some(1 | 4..=8)) => Keys::Steer,
        _ => arrow(end),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_terminal_says_by_itself_is_no_key() {
        for report in [
            &b""[..],
            b"\x1b[I",
            b"\x1b[O",
            b"\x1b[O\x1b[I",
            // The mouse moves, with and without Shift; the same in the older forms.
            b"\x1b[<35;10;5M",
            b"\x1b[<39;10;5M",
            b"\x1b[MC!!",
            b"\x1b[67;10;5M",
            // Answers to a program: cursor, name, mode, colour scheme, size, a colour, a version.
            b"\x1b[12;40R",
            b"\x1b[?62;22c",
            b"\x1b[>41;354;0c",
            b"\x1b[0n",
            b"\x1b[?997;1n",
            b"\x1b[?2026;2$y",
            b"\x1b[48;40;120;800;960t",
            b"\x1b[?5u",
            b"\x1b]11;rgb:1e1e/1e1e/2e2e\x1b\\",
            b"\x1b]4;1;rgb:ff/00/00\x07",
            b"\x1bP>|ladybird 1.0.0\x1b\\",
            b"\x1b_Gi=31;OK\x1b\\",
            // Shift alone, and keys that are let go.
            b"\x1b[57441;2u",
            b"\x1b[97;1:3u",
            b"\x1b[1;1:3B",
        ] {
            assert_eq!(Keys::of(report), Keys::Report, "{report:?}");
        }
    }

    #[test]
    fn arrows_and_the_wheel_choose_nothing() {
        for steer in [
            &b"\x1b[A"[..],
            b"\x1bOB",
            b"\x1b[1;2A",
            b"\x1b[1;1:1B",
            b"\x1b[H",
            b"\x1b[5~",
            b"\x1b[6~",
            b"\x1b[57419u",
            b"\x1b[<64;10;5M",
            b"\x1b[M`!!",
            b"\x1b[I\x1b[B",
        ] {
            assert_eq!(Keys::of(steer), Keys::Steer, "{steer:?}");
        }
    }

    #[test]
    fn everything_else_can_be_the_answer() {
        for keys in [
            &b"1"[..],
            b"y",
            b"\r",
            b"\t",
            b"\x1b",
            b"\x03",
            b" ",
            "예".as_bytes(),
            b"\x1b[B\r",
            b"\x1b[I1",
            // Shift+Tab takes "allow all edits" in Claude's menu.
            b"\x1b[Z",
            b"\x1b[97u",
            b"\x1b[13;1:1u",
            b"\x1b[200~text\x1b[201~",
            b"\x1b[3~",
            b"\x1b[15~",
            b"\x1bOP",
            // Shift+F3, which looks like a cursor in the first row.
            b"\x1b[1;2R",
            // A button of the mouse, pressed, dragged, let go.
            b"\x1b[<0;10;5M",
            b"\x1b[<32;10;5M",
            b"\x1b[<0;10;5m",
            b"\x1b[M !!",
            // Cut off in the middle: what follows would be read as letters.
            b"\x1b[",
            b"\x1b[<35;1",
            b"\x1b[M",
            b"\x1b]11;rgb:",
            b"\x1b]11;x\x1b",
        ] {
            assert_eq!(Keys::of(keys), Keys::Type, "{keys:?}");
        }
    }
}
