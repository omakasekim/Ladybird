//! Quick select (`hints.select`, `hints.open`): find what is worth copying on screen, label
//! it with home-row letters and act on a typed label.
//!
//! - Targets come from the visible rows of each pane, read as logical lines (soft wraps
//!   joined, wide-char spacers skipped), so a URL wrapped over two rows is one target and a
//!   label lands on the right cell next to Hangul/CJK text.
//! - Kinds, in priority order when matches overlap: OSC 8 hyperlinks, URLs, user patterns
//!   (`hint_patterns`), UUIDs, IPs, paths (`lb_term::links`, also used by cmd+click), git
//!   hashes, numbers. Setting `hint_kinds` turns built-in kinds off.
//! - Labels ([`crate::input::hints::labels`]) are unique and prefix-free; identical texts
//!   share one, and the targets nearest the bottom (the newest output) get the short ones.
//!   The same screen always gets the same labels.
//! - Opening goes through the app's `open_target` (term/open.rs rules); kinds that cannot be
//!   opened are copied.

use std::collections::HashMap;
use std::sync::OnceLock;

use lb_term::Terminal;
use lb_term::links::{LinkKind, find_links};
use regex::Regex;
use serde_json::Value;

use crate::theme::Resolved;
use crate::ui::{Painter, Rect, Weight};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Url,
    Path,
    Uuid,
    Ip,
    Hash,
    Number,
    /// Index into the user patterns.
    User(usize),
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Url => "url",
            Kind::Path => "path",
            Kind::Uuid => "uuid",
            Kind::Ip => "ip",
            Kind::Hash => "hash",
            Kind::Number => "number",
            Kind::User(_) => "user",
        }
    }

    /// Lower wins an overlap.
    fn priority(self) -> u32 {
        match self {
            Kind::Url => 0,
            Kind::User(i) => 1 + i as u32,
            Kind::Uuid => 1000,
            Kind::Ip => 1001,
            Kind::Path => 1002,
            Kind::Hash => 1003,
            Kind::Number => 1004,
        }
    }
}

/// What shift+label opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Open {
    Url(String),
    File {
        path: String,
        line: Option<u32>,
        col: Option<u32>,
    },
}

/// One labelled thing on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub kind: Kind,
    /// Viewport cells (row, col) of the first and last character, inclusive.
    pub start: (usize, usize),
    pub end: (usize, usize),
    /// What a label copies.
    pub text: String,
    pub open: Option<Open>,
}

struct UserPattern {
    re: Regex,
    open: Option<String>,
}

/// Compiled kinds and patterns from the settings.
pub struct Patterns {
    url: bool,
    path: bool,
    builtin: Vec<(Kind, &'static Regex)>,
    user: Vec<UserPattern>,
    /// Problems with user patterns (bad regex), for the trace / toast.
    pub errors: Vec<String>,
}

fn builtin_regexes() -> &'static [(Kind, Regex)] {
    static B: OnceLock<Vec<(Kind, Regex)>> = OnceLock::new();
    B.get_or_init(|| {
        let src: [(Kind, &str); 4] = [
            (
                Kind::Uuid,
                r"\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b",
            ),
            // Candidates only: validated with std::net parsing and boundary checks below.
            (
                Kind::Ip,
                r"\[?[0-9a-fA-F:]*:[0-9a-fA-F:.]+\]?(?::\d{1,5})?|\b\d{1,3}(?:\.\d{1,3}){3}(?::\d{1,5})?\b",
            ),
            (Kind::Hash, r"\b[0-9a-f]{7,40}\b"),
            (
                Kind::Number,
                r"\b0[xX][0-9a-fA-F]+\b|\b\d+(?:[.,_]\d+)*\b",
            ),
        ];
        src.into_iter()
            .filter_map(|(k, s)| Regex::new(s).ok().map(|r| (k, r)))
            .collect()
    })
}

impl Patterns {
    /// From the config settings (`hint_kinds`, `hint_patterns`); `None` = defaults.
    pub fn from_settings(settings: Option<&Value>) -> Patterns {
        let kinds: Option<Vec<&str>> = settings
            .and_then(|s| s.get("hint_kinds"))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect());
        let on = |k: &str| kinds.as_ref().is_none_or(|v| v.contains(&k));
        let builtin = builtin_regexes()
            .iter()
            .filter(|(k, _)| on(k.name()))
            .map(|(k, r)| (*k, r))
            .collect();
        let mut user = Vec::new();
        let mut errors = Vec::new();
        if let Some(list) = settings
            .and_then(|s| s.get("hint_patterns"))
            .and_then(Value::as_array)
        {
            for (i, p) in list.iter().enumerate() {
                let Some(src) = p.get("regex").and_then(Value::as_str) else {
                    errors.push(format!("hint_patterns entry {}: missing regex", i + 1));
                    continue;
                };
                match regex::RegexBuilder::new(src).size_limit(1 << 20).build() {
                    Ok(re) if !re.is_match("") => user.push(UserPattern {
                        re,
                        open: p.get("open").and_then(Value::as_str).map(str::to_owned),
                    }),
                    Ok(_) => errors.push(format!(
                        "hint_patterns entry {}: matches the empty string",
                        i + 1
                    )),
                    Err(e) => errors.push(format!("hint_patterns entry {}: {e}", i + 1)),
                }
            }
        }
        Patterns {
            url: on("url"),
            path: on("path"),
            builtin,
            user,
            errors,
        }
    }
}

/// A logical line of the viewport: its text and, per byte, the cell it came from.
struct LineText {
    text: String,
    cells: Vec<(usize, usize)>,
}

/// Visible rows of `t` as logical lines.
fn lines(t: &Terminal) -> Vec<LineText> {
    let rows = usize::from(t.rows());
    let mut out = Vec::new();
    let mut cur = LineText {
        text: String::new(),
        cells: Vec::new(),
    };
    for row in 0..rows {
        for (col, cell) in t.row(row).enumerate() {
            if cell.is_spacer() {
                continue;
            }
            let ch = if cell.c == '\0' { ' ' } else { cell.c };
            push(&mut cur, ch, row, col);
            if cell.has_extra
                && let Some(x) = t.cell_extra(row, col)
            {
                for z in x.zerowidth {
                    push(&mut cur, z, row, col);
                }
            }
        }
        if !t.row_wraps(row) || row + 1 == rows {
            out.push(std::mem::replace(
                &mut cur,
                LineText {
                    text: String::new(),
                    cells: Vec::new(),
                },
            ));
        }
    }
    out
}

fn push(l: &mut LineText, ch: char, row: usize, col: usize) {
    for _ in 0..ch.len_utf8() {
        l.cells.push((row, col));
    }
    l.text.push(ch);
}

fn word_byte(b: Option<&u8>) -> bool {
    b.is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

/// Post-filters for kinds whose regex only finds candidates.
fn accept(kind: Kind, text: &str, range: &std::ops::Range<usize>) -> bool {
    let s = &text[range.clone()];
    let bytes = text.as_bytes();
    let before = range.start.checked_sub(1).and_then(|i| bytes.get(i));
    let after = bytes.get(range.end);
    match kind {
        Kind::Ip => {
            // Not part of a longer token (`std::fs`, `1.2.3.4.5`, `a1:b2`).
            if word_byte(before)
                || word_byte(after)
                || before == Some(&b'.')
                || after == Some(&b'.')
            {
                return false;
            }
            is_ip(s)
        }
        Kind::Hash => {
            s.bytes().any(|b| b.is_ascii_digit()) && s.bytes().any(|b| b.is_ascii_alphabetic())
        }
        Kind::Number => {
            if before == Some(&b'.') || after == Some(&b'.') {
                return false;
            }
            let digits = s.bytes().filter(u8::is_ascii_digit).count();
            if s.starts_with("0x") || s.starts_with("0X") {
                s.len() >= 3
            } else {
                digits >= 3
            }
        }
        _ => true,
    }
}

/// An IPv4 or IPv6 address, optionally `[v6]` / with a `:port`.
fn is_ip(s: &str) -> bool {
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
    if s.parse::<Ipv4Addr>().is_ok() || s.parse::<SocketAddr>().is_ok() {
        return true;
    }
    let bare = s.trim_start_matches('[').trim_end_matches(']');
    // `::` alone and `a::b`-style short tokens are too often code; want two groups or more.
    bare.parse::<Ipv6Addr>().is_ok() && bare.split(':').filter(|g| !g.is_empty()).count() >= 2
}

/// A match before overlaps are resolved: (priority, byte range, kind, text, open).
type Cand = (u32, std::ops::Range<usize>, Kind, String, Option<Open>);

/// Everything labelled on `t`'s visible rows, in reading order.
pub fn find(t: &Terminal, pats: &Patterns) -> Vec<Found> {
    let mut out = Vec::new();
    // OSC 8 hyperlinks first: they win every overlap.
    let rows = usize::from(t.rows());
    let cols = usize::from(t.cols());
    let mut taken: Vec<((usize, usize), (usize, usize))> = Vec::new();
    if pats.url {
        for row in 0..rows {
            let mut col = 0;
            while col < cols {
                let Some(uri) = t.hyperlink_at(row, col) else {
                    col += 1;
                    continue;
                };
                let mut end = col;
                while end + 1 < cols && t.hyperlink_at(row, end + 1).as_deref() == Some(&uri) {
                    end += 1;
                }
                let open = match uri.strip_prefix("file://") {
                    Some(p) => Open::File {
                        path: p.find('/').map_or(p, |i| &p[i..]).to_owned(),
                        line: None,
                        col: None,
                    },
                    None => Open::Url(uri.clone()),
                };
                out.push(Found {
                    kind: Kind::Url,
                    start: (row, col),
                    end: (row, end),
                    text: uri,
                    open: Some(open),
                });
                taken.push(((row, col), (row, end)));
                col = end + 1;
            }
        }
    }
    for l in lines(t) {
        if l.text.trim().is_empty() {
            continue;
        }
        let mut cands: Vec<Cand> = Vec::new();
        if pats.url || pats.path {
            for link in find_links(&l.text) {
                let s = l.text[link.range.clone()].to_owned();
                match link.kind {
                    LinkKind::Url if pats.url => {
                        let open = Open::Url(s.clone());
                        cands.push((Kind::Url.priority(), link.range, Kind::Url, s, Some(open)));
                    }
                    LinkKind::FilePos { path, line, col } if pats.path => {
                        let open = Open::File { path, line, col };
                        cands.push((Kind::Path.priority(), link.range, Kind::Path, s, Some(open)));
                    }
                    _ => {}
                }
            }
        }
        for (i, u) in pats.user.iter().enumerate() {
            for caps in u.re.captures_iter(&l.text) {
                let Some(whole) = caps.get(0) else { continue };
                if whole.is_empty() {
                    continue;
                }
                let part = caps.get(1).unwrap_or(whole);
                let s = part.as_str().to_owned();
                let open = u.open.as_ref().map(|tpl| Open::Url(tpl.replace("{0}", &s)));
                let k = Kind::User(i);
                cands.push((k.priority(), whole.range(), k, s, open));
            }
        }
        for (k, re) in &pats.builtin {
            for m in re.find_iter(&l.text) {
                if accept(*k, &l.text, &m.range()) {
                    cands.push((k.priority(), m.range(), *k, m.as_str().to_owned(), None));
                }
            }
        }
        cands.sort_by(|a, b| {
            (a.0, a.1.start, std::cmp::Reverse(a.1.end)).cmp(&(
                b.0,
                b.1.start,
                std::cmp::Reverse(b.1.end),
            ))
        });
        let mut kept: Vec<(std::ops::Range<usize>, Kind, String, Option<Open>)> = Vec::new();
        for (_, r, k, s, o) in cands {
            if kept
                .iter()
                .any(|(q, ..)| r.start < q.end && q.start < r.end)
            {
                continue;
            }
            let (Some(&a), Some(&b)) = (l.cells.get(r.start), l.cells.get(r.end - 1)) else {
                continue;
            };
            if taken.iter().any(|&(s0, e0)| a <= e0 && s0 <= b) {
                continue;
            }
            kept.push((r, k, s, o));
        }
        kept.sort_by_key(|(r, ..)| r.start);
        for (r, kind, text, open) in kept {
            out.push(Found {
                kind,
                start: l.cells[r.start],
                end: l.cells[r.end - 1],
                text,
                open,
            });
        }
    }
    out.sort_by_key(|f| f.start);
    out
}

/// Labels for `found`: `labels[i]` is the label of `found[i]`. Identical texts share a label;
/// distinct texts get distinct, prefix-free labels, the shortest going to the newest (lowest)
/// targets.
pub fn assign(found: &[Found]) -> Vec<String> {
    let mut order: Vec<&str> = Vec::new();
    let mut index: HashMap<&str, usize> = HashMap::new();
    for f in found.iter().rev() {
        if !index.contains_key(f.text.as_str()) {
            index.insert(&f.text, order.len());
            order.push(&f.text);
        }
    }
    let pool = crate::input::hints::labels(order.len());
    found
        .iter()
        .map(|f| {
            index
                .get(f.text.as_str())
                .and_then(|&i| pool.get(i))
                .cloned()
                .unwrap_or_default()
        })
        .collect()
}

/// Paints one pane's targets: a faint accent wash over each target's cells (row by row) and
/// its label pill at the first cell. Labels not matching `typed` are skipped. `origin` is the
/// pane's cell-grid origin and `cell` the cell size, logical px.
pub fn draw(
    p: &mut dyn Painter,
    origin: (f32, f32),
    cell: (f32, f32),
    cols: usize,
    items: &[(&Found, &str)],
    typed: &str,
    t: &Resolved,
) {
    let wash = crate::theme::with_alpha(t.accent, 0.18);
    for (f, label) in items {
        if label.is_empty() || !label.starts_with(typed) {
            continue;
        }
        for row in f.start.0..=f.end.0 {
            let a = if row == f.start.0 { f.start.1 } else { 0 };
            let b = if row == f.end.0 {
                f.end.1
            } else {
                cols.saturating_sub(1)
            };
            if b < a {
                continue;
            }
            p.rect(
                Rect::new(
                    origin.0 + a as f32 * cell.0,
                    origin.1 + row as f32 * cell.1,
                    (b - a + 1) as f32 * cell.0,
                    cell.1,
                ),
                2.0,
                wash,
            );
        }
    }
    for (f, label) in items {
        if label.is_empty() || !label.starts_with(typed) {
            continue;
        }
        let x = origin.0 + f.start.1 as f32 * cell.0;
        let y = origin.1 + f.start.0 as f32 * cell.1;
        let (_, th) = p.measure(label, crate::chrome::hints::HINT_SIZE, Weight::Bold);
        let y = y + (cell.1 - th - 2.0) / 2.0;
        crate::chrome::hints::draw_hint_typed(p, x - 2.0, y, label, typed.chars().count(), t);
    }
}

/// The "type a label" pill at the bottom-right of a pane.
pub fn draw_pill(p: &mut dyn Painter, pane: Rect, text: &str, t: &Resolved) -> Rect {
    let size = super::copymode::PILL_SIZE;
    let (tw, th) = p.measure(text, size, Weight::Medium);
    let (w, h) = ((tw + 16.0).round(), (th + 6.0).round());
    let r = Rect::new(
        (pane.x + pane.w - w - 6.0).max(pane.x),
        pane.y + pane.h - h - 6.0,
        w,
        h,
    );
    p.shadow(r, h / 2.0, 6.0, t.shadow);
    p.rect(r, h / 2.0, t.surface);
    p.border(r, h / 2.0, 1.0, t.hairline);
    p.text(
        r.x + 8.0,
        r.y + 3.0,
        text,
        size,
        Weight::Medium,
        t.text_muted,
    );
    r
}

#[cfg(test)]
#[path = "hints_tests.rs"]
mod tests;
