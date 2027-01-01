//! Light pre-scan for the OSC sequences alacritty_terminal drops (7, 9, 777, 7501, 7711).
//!
//! The scanner only looks at bytes following an `ESC`, found with `memchr`, so plain text costs a
//! single vectorised search. It keeps its state across `feed` calls, so a sequence split over two
//! PTY reads is still recognised. Everything else is left to alacritty's parser, which sees the
//! same bytes (nothing is removed from the stream).

use lb_proto::model::StatusState;

use crate::TermEvent;
use crate::report::{self, Said};

/// Longest OSC payload we collect. Longer ones are ignored (they are not ours).
const MAX_PAYLOAD: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Ground,
    /// Saw ESC.
    Esc,
    /// Saw `ESC ]`, reading the numeric selector.
    Num,
    /// Inside an OSC we care about, collecting payload.
    Body,
    /// Saw ESC inside a body (expecting `\`).
    BodyEsc,
    /// Inside an OSC we do not care about (or overlong): skip to its terminator.
    Skip,
    SkipEsc,
}

/// An OSC 133 shell-integration marker, with the byte offset just past it in the fed chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Mark {
    pub offset: usize,
    pub kind: MarkKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MarkKind {
    /// 133;A
    PromptStart,
    /// 133;B
    CommandStart,
    /// 133;C
    OutputStart,
    /// 133;D[;exit]
    CommandEnd(Option<i32>),
}

#[derive(Debug)]
pub(crate) struct OscScanner {
    state: State,
    num: u32,
    num_len: u8,
    buf: Vec<u8>,
    /// The command that runs was announced by a mark with [`OWN`].
    own: bool,
    /// What programs said with OSC 7501, and how far the fed chunk was then. The caller takes it.
    pub(crate) said: Vec<(usize, Said)>,
}

/// What Ladybird's shell integration adds to its marks where a shell has marks of its own (`aid`: the id of an
/// application in the proposal for these marks).
const OWN: &[u8] = b"aid=ladybird";

impl Default for OscScanner {
    fn default() -> Self {
        OscScanner {
            state: State::Ground,
            num: 0,
            num_len: 0,
            buf: Vec::new(),
            own: false,
            said: Vec::new(),
        }
    }
}

fn osc_finder() -> &'static memchr::memmem::Finder<'static> {
    static F: std::sync::OnceLock<memchr::memmem::Finder<'static>> = std::sync::OnceLock::new();
    F.get_or_init(|| memchr::memmem::Finder::new(b"\x1b]"))
}

/// Where the OSC body in `b` ends: BEL, ESC, or CAN and SUB, which cancel it.
#[inline]
fn string_end(b: &[u8]) -> Option<usize> {
    let p = memchr::memchr3(0x07, 0x1b, 0x18, b);
    memchr::memchr(0x1a, &b[..p.unwrap_or(b.len())]).or(p)
}

fn interesting(num: u32) -> bool {
    matches!(num, 7 | 9 | 133 | 777 | 7501 | 7711)
}

impl OscScanner {
    /// Scan `bytes`, pushing recognised events to `out`.
    pub(crate) fn scan(&mut self, bytes: &[u8], out: &mut Vec<TermEvent>, marks: &mut Vec<Mark>) {
        let mut i = 0;
        let n = bytes.len();
        while i < n {
            match self.state {
                State::Ground => {
                    // Only `ESC ]` matters: a two-byte SIMD search skips CSI/SGR entirely.
                    match osc_finder().find(&bytes[i..]) {
                        Some(p) => {
                            i += p + 2;
                            self.num = 0;
                            self.num_len = 0;
                            self.state = State::Num;
                        }
                        None => {
                            if bytes.last() == Some(&0x1b) {
                                self.state = State::Esc;
                            }
                            return;
                        }
                    }
                }
                State::Esc => {
                    let b = bytes[i];
                    i += 1;
                    self.state = match b {
                        b']' => {
                            self.num = 0;
                            self.num_len = 0;
                            State::Num
                        }
                        0x1b => State::Esc,
                        _ => State::Ground,
                    };
                }
                State::Num => {
                    let b = bytes[i];
                    i += 1;
                    match b {
                        b'0'..=b'9' if self.num_len < 6 => {
                            self.num = self.num * 10 + u32::from(b - b'0');
                            self.num_len += 1;
                        }
                        b';' if self.num_len > 0 && interesting(self.num) => {
                            self.buf.clear();
                            self.state = State::Body;
                        }
                        0x07 | 0x18 | 0x1a => self.state = State::Ground,
                        0x1b => self.state = State::Esc,
                        _ => self.state = State::Skip,
                    }
                }
                State::Body => {
                    // Find the terminator quickly.
                    match string_end(&bytes[i..]) {
                        Some(p) => {
                            self.push_payload(&bytes[i..i + p]);
                            let b = bytes[i + p];
                            i += p + 1;
                            match b {
                                0x07 => {
                                    self.finish(out, marks, i, 1);
                                    self.state = State::Ground;
                                }
                                0x1b => self.state = State::BodyEsc,
                                _ => self.state = State::Ground,
                            }
                        }
                        None => {
                            self.push_payload(&bytes[i..]);
                            return;
                        }
                    }
                }
                State::BodyEsc => {
                    let b = bytes[i];
                    i += 1;
                    if b == b'\\' {
                        self.finish(out, marks, i, 2);
                        self.state = State::Ground;
                    } else if b == b']' {
                        // Aborted by a new OSC.
                        self.num = 0;
                        self.num_len = 0;
                        self.state = State::Num;
                    } else {
                        self.state = State::Ground;
                    }
                }
                State::Skip => match string_end(&bytes[i..]) {
                    Some(p) => {
                        let b = bytes[i + p];
                        i += p + 1;
                        self.state = if b == 0x1b {
                            State::SkipEsc
                        } else {
                            State::Ground
                        };
                    }
                    None => return,
                },
                State::SkipEsc => {
                    // ESC \ ends it; ESC anything-else also leaves the OSC (vte does the same).
                    let b = bytes[i];
                    if b == b']' {
                        i += 1;
                        self.num = 0;
                        self.num_len = 0;
                        self.state = State::Num;
                    } else if b == b'\\' {
                        i += 1;
                        self.state = State::Ground;
                    } else {
                        self.state = State::Esc;
                    }
                }
            }
        }
    }

    fn push_payload(&mut self, part: &[u8]) {
        if self.buf.len() + part.len() > MAX_PAYLOAD {
            // Too long to be one of ours: drop it and skip the rest.
            self.buf.clear();
            self.state = State::Skip;
            return;
        }
        self.buf.extend_from_slice(part);
    }

    /// Whether a mark is to be believed. fish 4 writes marks of its own beside those of Ladybird's shell
    /// integration: its end of a command comes first, and is wrong when the command was only stopped.
    fn counts(&mut self, kind: MarkKind) -> bool {
        let own = self.buf.split(|b| *b == b';').any(|p| p == OWN);
        match kind {
            MarkKind::OutputStart => self.own |= own,
            MarkKind::CommandEnd(_) if self.own && !own => return false,
            // A prompt before that is one of a shell in the shell, on another computer for example.
            MarkKind::CommandEnd(_) | MarkKind::PromptStart => self.own = false,
            MarkKind::CommandStart => {}
        }
        true
    }

    /// The sequence has ended at `offset`, with so many bytes.
    fn finish(
        &mut self,
        out: &mut Vec<TermEvent>,
        marks: &mut Vec<Mark>,
        offset: usize,
        end: usize,
    ) {
        if self.num == 133 {
            if let Some(kind) = parse_133(&self.buf)
                && self.counts(kind)
            {
                marks.push(Mark { offset, kind });
            }
            self.buf.clear();
            return;
        }
        if self.num == 7501 {
            if report::HEAD_LEN + self.buf.len() + end <= report::MAX_SEQUENCE
                && let Some(said) = report::read(&self.buf)
            {
                self.said.push((offset, said));
            }
            self.buf.clear();
            return;
        }
        let payload = String::from_utf8_lossy(&self.buf);
        parse_osc(self.num, &payload, out);
        self.buf.clear();
        if self.buf.capacity() > MAX_PAYLOAD {
            self.buf.shrink_to(256);
        }
    }
}

fn parse_133(p: &[u8]) -> Option<MarkKind> {
    let mut it = p.split(|&b| b == b';');
    let kind = match it.next()? {
        b"A" | b"P" => MarkKind::PromptStart,
        b"B" => MarkKind::CommandStart,
        b"C" => MarkKind::OutputStart,
        b"D" => {
            let code = it
                .next()
                .and_then(|c| std::str::from_utf8(c).ok())
                .and_then(|c| c.trim().parse::<i32>().ok());
            MarkKind::CommandEnd(code)
        }
        _ => return None,
    };
    if kind == MarkKind::PromptStart && p.first() == Some(&b'P') {
        // `P` (prompt-only, kitty/iTerm "secondary prompt") is not a new block.
        return None;
    }
    Some(kind)
}

/// Interpret one complete OSC (`num ; payload`).
/// Characters program output may not put into titles, labels, reasons, notifications or cwds:
/// C0/C1 controls and DEL (they reach `lb ls`, logs and native notifications, where an ESC or
/// CSI would be live again) and bidi overrides/isolates (visual spoofing).
pub(crate) fn unsafe_char(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Longest title / label / notification text kept (chars).
pub(crate) const MAX_TEXT: usize = 1024;

/// Drop [`unsafe_char`]s and cap the length (docs/SECURITY.md, "Program-controlled text").
pub fn clean_text(s: &str) -> String {
    s.chars()
        .filter(|c| !unsafe_char(*c))
        .take(MAX_TEXT)
        .collect()
}

fn parse_osc(num: u32, payload: &str, out: &mut Vec<TermEvent>) {
    match num {
        7 => {
            if let Some(path) = parse_file_url(payload).filter(|p| !p.chars().any(unsafe_char)) {
                out.push(TermEvent::Cwd(path));
            }
        }
        9 => {
            // ConEmu progress: `9;4;state;value`. Other `9;` sub-commands with a number are
            // ConEmu extensions too; plain text is a notification (iTerm2 / Windows Terminal).
            if let Some(rest) = payload.strip_prefix("4;") {
                let mut it = rest.split(';');
                let state = it.next().and_then(|s| s.parse::<u8>().ok()).unwrap_or(0);
                let value = it.next().and_then(|s| s.parse::<u8>().ok()).unwrap_or(0);
                out.push(TermEvent::Progress {
                    state,
                    value: value.min(100),
                });
            } else if payload
                .split(';')
                .next()
                .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            {
                // Other ConEmu numeric sub-commands: ignore.
            } else {
                out.push(TermEvent::Notify {
                    title: String::new(),
                    body: clean_text(payload),
                });
            }
        }
        777 => {
            // rxvt-unicode: `777;notify;title;body`.
            let mut it = payload.splitn(3, ';');
            if it.next() == Some("notify") {
                let title = clean_text(it.next().unwrap_or(""));
                let body = clean_text(it.next().unwrap_or(""));
                out.push(TermEvent::Notify { title, body });
            }
        }
        7711 => parse_7711(payload, out),
        _ => {}
    }
}

/// `status=working;reason=...`, `resume=<shell words>`, `label=<name>`.
fn parse_7711(payload: &str, out: &mut Vec<TermEvent>) {
    let mut status: Option<StatusState> = None;
    let mut reason: Option<String> = None;
    // `resume=` and `reason=` may contain `;`, so they take the rest of the payload.
    let mut rest = payload;
    while !rest.is_empty() {
        let (key, value, next) = match rest.split_once('=') {
            Some((k, v)) => {
                let k = k.trim();
                if k == "resume" || k == "reason" {
                    (k, v, "")
                } else {
                    match v.split_once(';') {
                        Some((v, n)) => (k, v, n),
                        None => (k, v, ""),
                    }
                }
            }
            None => match rest.split_once(';') {
                Some((_, n)) => {
                    rest = n;
                    continue;
                }
                None => break,
            },
        };
        match key {
            "status" => {
                status = match value.trim() {
                    "idle" => Some(StatusState::Idle),
                    "working" => Some(StatusState::Working),
                    "waiting" => Some(StatusState::Waiting),
                    "done" => Some(StatusState::Done),
                    "failed" => Some(StatusState::Failed),
                    _ => None,
                };
            }
            "reason" => reason = Some(clean_text(value)).filter(|s| !s.is_empty()),
            "resume" => {
                let words = shell_split(value);
                out.push(TermEvent::Resume(words));
            }
            "label" => {
                let l = value.trim();
                out.push(TermEvent::Label(clean_text(l)));
            }
            _ => {}
        }
        rest = next;
    }
    if let Some(state) = status {
        out.push(TermEvent::Status { state, reason });
    }
}

/// `file://host/path` → `/path` (percent-decoded). Plain absolute paths are accepted too.
pub(crate) fn parse_file_url(s: &str) -> Option<String> {
    let s = s.trim();
    let path = if let Some(rest) = s.strip_prefix("file://") {
        // Skip the host part.
        {
            let p = rest.find('/')?;
            &rest[p..]
        }
    } else if s.starts_with('/') {
        s
    } else {
        return None;
    };
    let decoded = percent_decode(path);
    if decoded.is_empty() {
        None
    } else {
        Some(decoded)
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = |c: u8| match c {
                b'0'..=b'9' => Some(c - b'0'),
                b'a'..=b'f' => Some(c - b'a' + 10),
                b'A'..=b'F' => Some(c - b'A' + 10),
                _ => None,
            };
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h << 4 | l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// POSIX-ish shell word splitting: single quotes, double quotes (with `\` escapes), backslash.
pub fn shell_split(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_word = true;
                for c in chars.by_ref() {
                    if c == '\'' {
                        break;
                    }
                    cur.push(c);
                }
            }
            '"' => {
                in_word = true;
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => match chars.peek() {
                            Some(&n @ ('"' | '\\' | '$' | '`')) => {
                                cur.push(n);
                                chars.next();
                            }
                            _ => cur.push('\\'),
                        },
                        _ => cur.push(c),
                    }
                }
            }
            '\\' => {
                in_word = true;
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            c => {
                in_word = true;
                cur.push(c);
            }
        }
    }
    if in_word {
        words.push(cur);
    }
    words
}

/// Quote words so `shell_split` (and sh) gives them back.
pub fn shell_join(words: &[String]) -> String {
    let mut out = String::new();
    for (i, w) in words.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let safe = !w.is_empty()
            && w.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_./=:,+@%".contains(&b));
        if safe {
            out.push_str(w);
        } else {
            out.push('\'');
            out.push_str(&w.replace('\'', "'\\''"));
            out.push('\'');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan_all(chunks: &[&[u8]]) -> Vec<TermEvent> {
        let mut s = OscScanner::default();
        let mut out = Vec::new();
        let mut marks = Vec::new();
        for c in chunks {
            s.scan(c, &mut out, &mut marks);
        }
        out
    }

    #[test]
    fn a_cancelled_string_is_dropped() {
        for cut in ["\x18", "\x1a"] {
            let s = format!("\x1b]7711;status=working{cut}\x07\x1b]7711;status=idle\x07");
            let ev = scan_all(&[s.as_bytes()]);
            assert_eq!(ev.len(), 1, "{cut:?} {ev:?}");
            assert!(matches!(
                ev[0],
                TermEvent::Status {
                    state: StatusState::Idle,
                    ..
                }
            ));
        }
    }

    #[test]
    fn status_split_across_chunks() {
        let ev = scan_all(&[
            b"hello \x1b]77",
            b"11;status=work",
            b"ing;reason=tests\x1b",
            b"\\ more",
        ]);
        assert_eq!(
            ev,
            vec![TermEvent::Status {
                state: StatusState::Working,
                reason: Some("tests".into())
            }]
        );
    }

    #[test]
    fn resume_label_bel() {
        let ev = scan_all(&[b"\x1b]7711;resume=claude --resume 'a b'\x07\x1b]7711;label=tests\x07\x1b]7711;label=\x07"]);
        assert_eq!(
            ev,
            vec![
                TermEvent::Resume(vec!["claude".into(), "--resume".into(), "a b".into()]),
                TermEvent::Label("tests".into()),
                TermEvent::Label(String::new()),
            ]
        );
    }

    #[test]
    fn cwd_and_notify() {
        let ev = scan_all(&[
            b"\x1b]7;file://mac.local/Users/x/my%20proj\x1b\\",
            b"\x1b]9;Build finished\x07",
            b"\x1b]9;4;1;40\x07",
            b"\x1b]777;notify;Claude;Needs you\x07",
        ]);
        assert_eq!(
            ev,
            vec![
                TermEvent::Cwd("/Users/x/my proj".into()),
                TermEvent::Notify {
                    title: String::new(),
                    body: "Build finished".into()
                },
                TermEvent::Progress {
                    state: 1,
                    value: 40
                },
                TermEvent::Notify {
                    title: "Claude".into(),
                    body: "Needs you".into()
                },
            ]
        );
    }

    #[test]
    fn ignores_other_oscs_and_csi() {
        let ev = scan_all(&[
            b"\x1b[31mred\x1b]0;title\x07\x1b]8;;http://x\x1b\\link\x1b]52;c;aGk=\x07\x1b]77;x\x07",
        ]);
        assert!(ev.is_empty(), "{ev:?}");
    }

    #[test]
    fn overlong_is_dropped() {
        let mut big = b"\x1b]7711;label=".to_vec();
        big.extend(std::iter::repeat_n(b'a', 10_000));
        big.extend_from_slice(b"\x07\x1b]7711;status=done\x07");
        let ev = scan_all(&[&big]);
        assert_eq!(
            ev,
            vec![TermEvent::Status {
                state: StatusState::Done,
                reason: None
            }]
        );
    }

    #[test]
    fn marks_133() {
        let mut s = OscScanner::default();
        let (mut out, mut marks) = (Vec::new(), Vec::new());
        let input = b"\x1b]133;A\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07out\r\n\x1b]133;D;2\x1b\\";
        s.scan(input, &mut out, &mut marks);
        let kinds: Vec<_> = marks.iter().map(|m| m.kind).collect();
        assert_eq!(
            kinds,
            vec![
                MarkKind::PromptStart,
                MarkKind::CommandStart,
                MarkKind::OutputStart,
                MarkKind::CommandEnd(Some(2))
            ]
        );
        assert_eq!(marks[0].offset, 8);
        assert_eq!(marks[3].offset, input.len());
        assert!(out.is_empty());
    }

    /// fish 4 says 0 of a command that was stopped with ctrl+z, before the integration says 148.
    #[test]
    fn who_announced_a_command_says_how_it_ended() {
        let ends = |input: &str| -> Vec<Option<i32>> {
            let mut s = OscScanner::default();
            let (mut out, mut marks) = (Vec::new(), Vec::new());
            s.scan(input.as_bytes(), &mut out, &mut marks);
            let code = |m: &Mark| match m.kind {
                MarkKind::CommandEnd(code) => Some(code),
                _ => None,
            };
            marks.iter().filter_map(code).collect()
        };
        let (start, end) = ("\x1b]133;C;aid=ladybird\x07", ";aid=ladybird\x07");
        let its = "\x1b]133;C;cmdline_url=cat\x07";
        let stopped = format!("\x1b]133;D;0\x07\x1b]133;D;148{end}\x1b]133;A\x07");
        assert_eq!(ends(&format!("{its}{start}^Z{stopped}")), [Some(148)]);
        assert_eq!(ends(&format!("{start}{its}^Z{stopped}")), [Some(148)]);
        // The next command, by a shell without the integration, and one in a shell on another computer.
        let plain = "\x1b]133;C\x07\x1b]133;D;1\x07";
        assert_eq!(
            ends(&format!("{start}{stopped}{plain}")),
            [Some(148), Some(1)]
        );
        assert_eq!(
            ends(&format!("{start}\x1b]133;A\x07{plain}\x1b]133;D;2{end}")),
            [Some(1), Some(2)]
        );
    }

    #[test]
    fn shell_words() {
        assert_eq!(
            shell_split(r#"a "b c" 'd e' f\ g "h\"i""#),
            vec!["a", "b c", "d e", "f g", "h\"i"]
        );
        let w: Vec<String> = vec!["claude".into(), "--x".into(), "it's".into(), "".into()];
        assert_eq!(shell_split(&shell_join(&w)), w);
    }
}
