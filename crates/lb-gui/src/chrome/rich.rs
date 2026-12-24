//! Lines that mix UI text with monospace code: fingerprints and paths in the SSH prompt, code
//! in an AI answer. A `Code` list holds the byte ranges of a string set in the terminal font;
//! wrapping, measuring and drawing all take it, so a line never ends up wider than measured.

use super::Ctx;
use super::style::{FONT, RectExt};
use super::text::Measurer;
use crate::ui::{Painter, Rect, Rgba, Weight};

/// Byte ranges (sorted, not overlapping) drawn in [`Weight::Mono`].
pub type Code = Vec<(usize, usize)>;

/// Horizontal room around the tint of inline code.
const TINT_PAD: f32 = 2.0;

/// The words of a prompt line that are code: key fingerprints and file paths. Sentence
/// punctuation after them stays in the UI font.
pub fn code_words(line: &str) -> Code {
    let mut out = Code::new();
    let mut at = 0;
    for word in line.split(' ') {
        let start = at;
        at += word.len() + 1;
        let body = word.trim_end_matches(['.', ',', ';', ')']);
        let hash = ["SHA256:", "MD5:"]
            .iter()
            .any(|p| body.len() > p.len() && body.starts_with(p));
        let path = body.len() > 1 && (body.starts_with("~/") || body.starts_with('/'));
        if hash || path {
            out.push((start, start + body.len()));
        }
    }
    out
}

/// An answer's text with its code found: fenced blocks (the fence lines are dropped, the block
/// keeps its line breaks) and `` `inline` `` spans on one line (the backticks are dropped).
/// Anything else, a lone backtick included, stays as written. Returns the text, the code ranges
/// and which of them are fenced.
pub fn split_code(text: &str) -> (String, Code, Vec<bool>) {
    let mut out = String::with_capacity(text.len());
    let mut code = Code::new();
    let mut fenced = Vec::new();
    // Start of the open block in `out`.
    let mut block: Option<usize> = None;
    let mut first = true;
    let close = |out: &String, start: usize, code: &mut Code, fenced: &mut Vec<bool>| {
        if out.len() > start {
            code.push((start, out.len()));
            fenced.push(true);
        }
    };
    for line in text.split('\n') {
        if line.trim_start().starts_with("```") {
            match block.take() {
                Some(start) => close(&out, start, &mut code, &mut fenced),
                // The block starts after the newline its first line will add.
                None => block = Some(out.len() + usize::from(!first)),
            }
            continue;
        }
        if !first {
            out.push('\n');
        }
        first = false;
        if block.is_some() {
            out.push_str(line);
            continue;
        }
        let mut rest = line;
        while let Some(a) = rest.find('`') {
            let Some(b) = rest[a + 1..].find('`').filter(|&b| b > 0) else {
                break;
            };
            out.push_str(&rest[..a]);
            let start = out.len();
            out.push_str(&rest[a + 1..a + 1 + b]);
            code.push((start, out.len()));
            fenced.push(false);
            rest = &rest[a + 2 + b..];
        }
        out.push_str(rest);
    }
    if let Some(start) = block {
        close(&out, start, &mut code, &mut fenced);
    }
    (out, code, fenced)
}

/// The sentence of an empty list, in the middle of `r`: what is not there, and the command that makes
/// one, between backticks in the text.
pub fn note(cx: &mut Ctx, r: Rect, text: &str) {
    let (text, code, _) = split_code(text);
    let line = Rich {
        text: &text,
        code: &code,
        size: FONT,
        weight: Weight::Regular,
    };
    let lh = cx.m.line_h(cx.p, FONT, Weight::Regular);
    let at = (r.x, r.center_v(lh));
    cx.p.push_clip(r);
    line.draw(cx.p, cx.m, at, (0, text.len()), cx.t.text_muted, None);
    cx.p.pop_clip();
}

/// The pieces of `a..b`: (start, end, is code, index into `code`).
fn pieces(code: &Code, a: usize, b: usize) -> impl Iterator<Item = (usize, usize, Option<usize>)> {
    let mut at = a;
    let mut k = code.partition_point(|r| r.1 <= a);
    std::iter::from_fn(move || {
        if at >= b {
            return None;
        }
        let (start, end, kind) = match code.get(k) {
            Some(&(s, e)) if s <= at => {
                k += 1;
                (at, e.min(b), Some(k - 1))
            }
            Some(&(s, _)) if s < b => (at, s, None),
            _ => (at, b, None),
        };
        at = end;
        Some((start, end, kind))
    })
}

/// The size and UI weight of a mixed text and its code ranges.
#[derive(Clone, Copy)]
pub struct Rich<'a> {
    pub text: &'a str,
    pub code: &'a Code,
    pub size: f32,
    pub weight: Weight,
}

impl Rich<'_> {
    /// Width of bytes `a..b`.
    pub fn width(&self, p: &mut dyn Painter, m: &mut Measurer, a: usize, b: usize) -> f32 {
        pieces(self.code, a, b)
            .map(|(s, e, k)| {
                let w = if k.is_some() {
                    Weight::Mono
                } else {
                    self.weight
                };
                m.width(p, &self.text[s..e], self.size, w)
            })
            .sum()
    }

    /// Word-wraps to `max_w` ([`super::ai::wrap_with`]).
    pub fn wrap(&self, p: &mut dyn Painter, m: &mut Measurer, max_w: f32) -> Vec<(usize, usize)> {
        super::ai::wrap_with(self.text, max_w, &mut |a, b| self.width(p, m, a, b))
    }

    /// Draws bytes `a..b` with their line box's top left at (x, y). With `tint`, inline code
    /// sits on a faint tint of that colour.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        p: &mut dyn Painter,
        m: &mut Measurer,
        (x, y): (f32, f32),
        (a, b): (usize, usize),
        color: Rgba,
        tint: Option<(Rgba, &[bool])>,
    ) {
        let mut x = x;
        for (s, e, k) in pieces(self.code, a, b) {
            let piece = &self.text[s..e];
            let weight = if k.is_some() {
                Weight::Mono
            } else {
                self.weight
            };
            let (w, h) = m.measure(p, piece, self.size, weight);
            if let (Some(k), Some((c, fenced))) = (k, tint)
                && !fenced.get(k).copied().unwrap_or(false)
            {
                let r = Rect::new(x - TINT_PAD, y, w + 2.0 * TINT_PAD, h.ceil());
                p.rect(r, 3.0, c);
            }
            p.text(x, y, piece, self.size, weight, color);
            x += w;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::testing::{Op, Recorder, char_w};

    fn code_of(line: &str) -> Vec<&str> {
        code_words(line)
            .into_iter()
            .map(|(a, b)| &line[a..b])
            .collect()
    }

    #[test]
    fn prompt_lines_find_fingerprints_and_paths() {
        assert_eq!(
            code_of("ED25519 key fingerprint is SHA256:aB+/9x."),
            ["SHA256:aB+/9x"]
        );
        assert_eq!(
            code_of("Recorded in ~/.ssh/known_hosts:12"),
            ["~/.ssh/known_hosts:12"]
        );
        assert_eq!(code_of("(see /etc/ssh/ssh_hosts)"), ["/etc/ssh/ssh_hosts"]);
        assert_eq!(code_of("see /etc/ssh/x, or not"), ["/etc/ssh/x"]);
        assert!(code_of("and / or SHA256: nothing").is_empty());
    }

    #[test]
    fn answers_split_into_text_and_code() {
        let (t, c, f) = split_code("Use `cargo build`, not `biuld`.\n```sh\ncargo build\n```\nEnd");
        assert_eq!(t, "Use cargo build, not biuld.\ncargo build\nEnd");
        let parts: Vec<&str> = c.iter().map(|&(a, b)| &t[a..b]).collect();
        assert_eq!(parts, ["cargo build", "biuld", "cargo build"]);
        assert_eq!(f, [false, false, true]);
        // A block still streaming is code to its end; a lone backtick is text.
        let (t, c, f) = split_code("a ` b\n```\nls -la\ncd");
        assert_eq!(t, "a ` b\nls -la\ncd");
        assert_eq!(&t[c[0].0..c[0].1], "ls -la\ncd");
        assert_eq!(f, [true]);
        // A text that starts with a block, and an empty one.
        let (t, c, _) = split_code("```\nls\n```");
        assert_eq!((t.as_str(), c.len()), ("ls", 1));
        assert_eq!(split_code("``"), ("``".to_string(), vec![], vec![]));
        assert_eq!(split_code(""), (String::new(), vec![], vec![]));
        assert_eq!(split_code("```\n```").1, vec![]);
    }

    #[test]
    fn wrapped_lines_fit_and_pieces_keep_their_font() {
        let (text, code, fenced) = split_code("run `cargo test --workspace` and read the output");
        let r = Rich {
            text: &text,
            code: &code,
            size: 13.0,
            weight: Weight::Regular,
        };
        let mut p = Recorder::default();
        let mut m = Measurer::default();
        let max = 20.0 * char_w(13.0);
        let lines = r.wrap(&mut p, &mut m, max);
        assert!(lines.len() >= 3, "{lines:?}");
        for &(a, b) in &lines {
            assert!(r.width(&mut p, &mut m, a, b) <= max + 0.01);
        }
        let tint = Rgba([1.0, 1.0, 1.0, 0.1]);
        for (i, &l) in lines.iter().enumerate() {
            let at = (0.0, i as f32 * 20.0);
            r.draw(&mut p, &mut m, at, l, tint, Some((tint, &fenced)));
        }
        let mono: String = p
            .ops
            .iter()
            .filter_map(|o| match o {
                Op::Text(_, _, t, _, Weight::Mono, _) => Some(format!("{t}|")),
                _ => None,
            })
            .collect();
        assert_eq!(mono.replace('|', " ").trim(), "cargo test --workspace");
        assert!(p.ops.iter().any(|o| matches!(o, Op::Rect(..))));
    }
}
