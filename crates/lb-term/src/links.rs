//! Link detection in one line of terminal text: URLs and `file:line[:col]` positions.
//! Pure and allocation-light; checking that a file exists is the caller's job.
//!
//! The scanner is a single left-to-right pass over the bytes. It walks maximal runs of
//! path characters; at the start of each run it tries a URL scheme and the Python
//! traceback form, otherwise it treats the run as a candidate path and looks for a
//! `:line[:col]` or `(line[,col])` suffix right after it. Allocation is limited to the
//! returned `Vec` and the `path` strings.

use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkKind {
    Url,
    /// A path with an optional position. `path` is as written (may be relative to the pane cwd).
    FilePos {
        path: String,
        line: Option<u32>,
        col: Option<u32>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// Byte range in the input text.
    pub range: Range<usize>,
    pub kind: LinkKind,
}

/// Find URLs and file positions in `text` (one visual line, or soft-wrapped lines joined).
///
/// Links are returned sorted by start and never overlap.
pub fn find_links(text: &str) -> Vec<Link> {
    let b = text.as_bytes();
    let n = b.len();
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        let c = b[i];
        if c < 0x80 {
            if !is_path_byte(c) {
                i += 1;
                continue;
            }
        } else {
            match char_at(text, i) {
                Some(ch) if is_cjk_letter(ch) => {
                    if let Err(j) = cjk_run_start(text, i) {
                        i = j;
                        continue;
                    }
                }
                Some(ch) if is_path_unicode_char(ch) => {}
                Some(ch) => {
                    i += ch.len_utf8();
                    continue;
                }
                None => break,
            }
        }
        // `i` is the start of a run of path characters.
        if c == b'F'
            && let Some(link) = python_frame(text, i)
        {
            i = link.range.end;
            out.push(link);
            continue;
        }
        if c.is_ascii_alphabetic()
            && let Some(end) = url_at(text, i)
        {
            out.push(Link {
                range: i..end,
                kind: LinkKind::Url,
            });
            i = end;
            continue;
        }
        let run_end = scan_run(text, i);
        if let Some(end) = bare_host_port_at(text, i, run_end) {
            out.push(Link {
                range: i..end,
                kind: LinkKind::Url,
            });
            i = end;
            continue;
        }
        i = file_link(text, i, run_end, &mut out).max(i + 1);
    }
    out
}

/// Map a byte range of `text` to a range of char indices (one per `char`).
///
/// Terminal rows store one char per cell, with wide chars followed by a spacer cell; the
/// caller adds those spacers if it needs screen columns.
pub fn char_range(text: &str, range: &Range<usize>) -> Range<usize> {
    let start = text
        .char_indices()
        .take_while(|(b, _)| *b < range.start)
        .count();
    let len = text
        .char_indices()
        .skip(start)
        .take_while(|(b, _)| *b < range.end)
        .count();
    start..start + len
}

/// ASCII bytes that may appear in a path.
#[inline]
fn is_path_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-' | b'/' | b'~' | b'+' | b'@')
}

#[inline]
fn char_at(text: &str, i: usize) -> Option<char> {
    text.get(i..).and_then(|s| s.chars().next())
}

/// True for CJK, Hangul, Kana, and fullwidth characters (letters and punctuation alike).
#[inline]
fn is_cjk_or_fullwidth(ch: char) -> bool {
    matches!(
        ch,
        '\u{1100}'..='\u{11FF}' // Hangul Jamo
        | '\u{2E80}'..='\u{2EFF}' // CJK Radicals Supplement
        | '\u{2F00}'..='\u{2FDF}' // Kangxi Radicals
        | '\u{3000}'..='\u{303F}' // CJK Symbols and Punctuation
        | '\u{3040}'..='\u{309F}' // Hiragana
        | '\u{30A0}'..='\u{30FF}' // Katakana
        | '\u{3100}'..='\u{312F}' // Bopomofo
        | '\u{3130}'..='\u{318F}' // Hangul Compatibility Jamo
        | '\u{31A0}'..='\u{31BF}' // Bopomofo Extended
        | '\u{31F0}'..='\u{31FF}' // Katakana Phonetic Extensions
        | '\u{3200}'..='\u{32FF}' // Enclosed CJK Letters and Months
        | '\u{3300}'..='\u{33FF}' // CJK Compatibility
        | '\u{3400}'..='\u{4DBF}' // CJK Unified Ideographs Extension A
        | '\u{4E00}'..='\u{9FFF}' // CJK Unified Ideographs
        | '\u{A960}'..='\u{A97F}' // Hangul Jamo Extended-A
        | '\u{AC00}'..='\u{D7FF}' // Hangul Syllables + Jamo Extended-B
        | '\u{F900}'..='\u{FAFF}' // CJK Compatibility Ideographs
        | '\u{FF00}'..='\u{FFEF}' // Halfwidth and Fullwidth Forms
        | '\u{20000}'..='\u{2FFFF}' // CJK Extensions B-F & Compatibility Supplement
        | '\u{30000}'..='\u{323AF}' // CJK Extensions G-I
    )
}

/// CJK and fullwidth punctuation (`「」『』【】（）、。・` and the whole CJK Symbols and
/// Halfwidth/Fullwidth Forms blocks): always ends a path and is never part of one.
/// `々` (U+3005, the ideographic iteration mark, as in `佐々木`) is a letter, not punctuation.
#[inline]
fn is_cjk_punct(ch: char) -> bool {
    matches!(
        ch,
        '\u{3000}'..='\u{3004}'
            | '\u{3006}'..='\u{303F}'
            | '\u{FF00}'..='\u{FFEF}'
            | '\u{FE10}'..='\u{FE1F}' // Vertical Forms
            | '\u{FE30}'..='\u{FE6F}' // CJK Compatibility Forms, Small Form Variants
            | '\u{30A0}' // Katakana-Hiragana double hyphen
            | '\u{30FB}' // Katakana middle dot `・`
    )
}

/// Non-ASCII characters allowed inside a file path: letters such as `é`, and CJK, Hangul
/// and Kana letters (whose placement [`scan_run`] restricts), but never CJK punctuation.
#[inline]
fn is_path_unicode_char(ch: char) -> bool {
    ch.is_alphabetic() && !is_cjk_punct(ch)
}

/// A CJK, Hangul or Kana letter that may form a path component.
#[inline]
fn is_cjk_letter(ch: char) -> bool {
    is_cjk_or_fullwidth(ch) && is_path_unicode_char(ch)
}

/// Where a run of path characters may start, given a CJK letter at `i`.
///
/// CJK text glued to an ASCII path (`파일src/main.rs`, `路径/tmp/a.txt`) is prose, so the
/// path starts after the CJK word: returns `Err(end_of_cjk_word)`. A run that begins with
/// a whole CJK component (`文書/メモ.md`) or a CJK name with an extension (`メモ.md`)
/// starts at `i`: returns `Ok(())`.
fn cjk_run_start(text: &str, i: usize) -> Result<(), usize> {
    let mut j = i;
    while let Some(ch) = char_at(text, j).filter(|&ch| is_cjk_letter(ch)) {
        j += ch.len_utf8();
    }
    let b = text.as_bytes();
    match b.get(j) {
        // `メモ.md`: a CJK name with an ASCII extension.
        Some(b'.') if b.get(j + 1).is_some_and(u8::is_ascii_alphanumeric) => Ok(()),
        // `文書/メモ.md`: the next component is CJK too. Otherwise (`路径/tmp`) the `/`
        // starts an absolute path of its own.
        Some(b'/') if char_at(text, j + 1).is_some_and(is_cjk_letter) => Ok(()),
        _ => Err(j),
    }
}

/// Class of the previous character while scanning a run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Prev {
    /// Run start or right after a `/`: a new component begins.
    Sep,
    /// A CJK, Hangul or Kana letter.
    Cjk,
    /// Any other path character (ASCII or non-CJK letters such as `é`).
    Other,
}

/// End of the run of path characters starting at `s`.
///
/// Inside one component, a CJK letter after a non-CJK path character ends the run
/// (`a.txtです`), and a non-CJK character after a CJK letter ends it too, except for `.`
/// (an extension: `メモ.md`) and `/` (a new component: `文書/メモ.md`).
fn scan_run(text: &str, s: usize) -> usize {
    let b = text.as_bytes();
    let mut e = s;
    let mut prev = Prev::Sep;
    while e < b.len() {
        let c = b[e];
        if c < 0x80 {
            if !is_path_byte(c) || (prev == Prev::Cjk && c != b'.' && c != b'/') {
                break;
            }
            prev = if c == b'/' { Prev::Sep } else { Prev::Other };
            e += 1;
        } else {
            match char_at(text, e) {
                Some(ch) if is_path_unicode_char(ch) => {
                    let cjk = is_cjk_letter(ch);
                    if cjk && prev == Prev::Other || !cjk && prev == Prev::Cjk {
                        break;
                    }
                    prev = if cjk { Prev::Cjk } else { Prev::Other };
                    e += ch.len_utf8();
                }
                _ => break,
            }
        }
    }
    e
}

#[inline]
fn starts_with_ci(hay: &[u8], needle: &[u8]) -> bool {
    hay.len() >= needle.len() && hay[..needle.len()].eq_ignore_ascii_case(needle)
}

/// CJK and fullwidth punctuation, which ends a URL just like whitespace.
#[inline]
fn is_wide_punct(ch: char) -> bool {
    matches!(ch, '\u{3000}'..='\u{303F}' | '\u{FF01}'..='\u{FF0F}' | '\u{FF1A}'..='\u{FF20}')
        || matches!(ch, '\u{FF3B}'..='\u{FF40}' | '\u{FF5B}'..='\u{FF65}')
}

/// Scan a URL body starting at `body` and trim trailing punctuation / unbalanced closers.
/// `min_end` is the minimum valid end offset (equals `body` for normal URLs).
fn scan_url_tail(text: &str, body: usize, min_end: usize) -> usize {
    let b = text.as_bytes();
    let mut end = body;
    // Bracket balance: (open, close) counts for (), [], {}.
    let mut bal = [(0usize, 0usize); 3];
    while end < b.len() {
        let c = b[end];
        if c < 0x80 {
            if c <= b' ' || c == 0x7f || matches!(c, b'"' | b'\'' | b'`' | b'<' | b'>') {
                break;
            }
            match c {
                b'(' => bal[0].0 += 1,
                b')' => bal[0].1 += 1,
                b'[' => bal[1].0 += 1,
                b']' => bal[1].1 += 1,
                b'{' => bal[2].0 += 1,
                b'}' => bal[2].1 += 1,
                _ => {}
            }
            end += 1;
        } else {
            match char_at(text, end) {
                Some(ch) if !ch.is_whitespace() && !is_wide_punct(ch) => end += ch.len_utf8(),
                _ => break,
            }
        }
    }
    while end > min_end {
        let k = match b[end - 1] {
            b'.' | b',' | b';' | b':' | b'!' | b'?' => {
                end -= 1;
                continue;
            }
            b')' => 0,
            b']' => 1,
            b'}' => 2,
            _ => break,
        };
        if bal[k].1 > bal[k].0 {
            bal[k].1 -= 1;
            end -= 1;
        } else {
            break;
        }
    }
    end
}

/// If a URL starts at `s`, return its (trimmed) end.
fn url_at(text: &str, s: usize) -> Option<usize> {
    let b = text.as_bytes();
    let rest = &b[s..];
    const SCHEMES: [&[u8]; 6] = [
        b"https://",
        b"http://",
        b"file://",
        b"ftp://",
        b"ssh://",
        b"mailto:",
    ];
    let mut www = false;
    let prefix = match SCHEMES.iter().find(|p| starts_with_ci(rest, p)) {
        Some(p) => p.len(),
        None if starts_with_ci(rest, b"www.") => {
            www = true;
            4
        }
        None => return None,
    };
    let body = s + prefix;
    let end = scan_url_tail(text, body, body);
    if end == body {
        return None;
    }
    if www && !www_host_ok(&b[body..end]) {
        return None;
    }
    Some(end)
}

/// Known source, config, and data extensions so `foo.rs:42` stays a file rather than a host.
fn is_known_source_ext(ext: &[u8]) -> bool {
    let Ok(s) = std::str::from_utf8(ext) else {
        return false;
    };
    matches!(
        s.to_ascii_lowercase().as_str(),
        "rs" | "py"
            | "pyi"
            | "pyw"
            | "pyx"
            | "go"
            | "js"
            | "mjs"
            | "cjs"
            | "jsx"
            | "ts"
            | "mts"
            | "cts"
            | "tsx"
            | "c"
            | "h"
            | "cc"
            | "hh"
            | "cpp"
            | "cxx"
            | "hpp"
            | "hxx"
            | "m"
            | "mm"
            | "md"
            | "mdx"
            | "markdown"
            | "txt"
            | "text"
            | "json"
            | "jsonc"
            | "json5"
            | "jsonl"
            | "ndjson"
            | "toml"
            | "yaml"
            | "yml"
            | "lock"
            | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "ksh"
            | "csh"
            | "ps1"
            | "bat"
            | "cmd"
            | "rb"
            | "erb"
            | "rake"
            | "pl"
            | "pm"
            | "php"
            | "lua"
            | "luau"
            | "java"
            | "kt"
            | "kts"
            | "scala"
            | "groovy"
            | "clj"
            | "cljs"
            | "cljc"
            | "cs"
            | "fs"
            | "fsx"
            | "vb"
            | "swift"
            | "dart"
            | "hs"
            | "lhs"
            | "ml"
            | "mli"
            | "erl"
            | "hrl"
            | "ex"
            | "exs"
            | "elm"
            | "gleam"
            | "zig"
            | "nim"
            | "jl"
            | "cr"
            | "odin"
            | "ada"
            | "asm"
            | "f90"
            | "r"
            | "rmd"
            | "sql"
            | "sol"
            | "css"
            | "scss"
            | "sass"
            | "less"
            | "html"
            | "htm"
            | "xml"
            | "xsl"
            | "xslt"
            | "svg"
            | "vue"
            | "svelte"
            | "astro"
            | "wasm"
            | "wat"
            | "proto"
            | "graphql"
            | "gql"
            | "tf"
            | "tfvars"
            | "hcl"
            | "nix"
            | "mk"
            | "cmake"
            | "gradle"
            | "sbt"
            | "bzl"
            | "star"
            | "ini"
            | "cfg"
            | "conf"
            | "env"
            | "properties"
            | "plist"
            | "csv"
            | "tsv"
            | "log"
            | "rst"
            | "adoc"
            | "tex"
            | "bib"
            | "sty"
            | "cls"
            | "diff"
            | "patch"
            | "sum"
            | "mod"
            | "ron"
            | "edn"
            | "map"
            | "snap"
            | "dts"
            | "dtsi"
            | "ld"
            | "rc"
            | "po"
            | "pot"
            | "cu"
            | "cuh"
            | "wgsl"
            | "glsl"
            | "hlsl"
            | "vert"
            | "frag"
            | "metal"
            | "awk"
            | "sed"
            | "hbs"
            | "ejs"
            | "pug"
            | "haml"
            | "slim"
            | "twig"
            | "liquid"
            | "tpl"
            | "tmpl"
            | "jinja"
            | "j2"
    )
}

/// True if `host` is a valid dotted-quad IPv4 address (each octet 0..=255).
fn is_ipv4(host: &[u8]) -> bool {
    let mut parts = 0usize;
    for part in host.split(|&b| b == b'.') {
        if part.is_empty() || part.len() > 3 || !part.iter().all(u8::is_ascii_digit) {
            return false;
        }
        let Ok(s) = std::str::from_utf8(part) else {
            return false;
        };
        if s.parse::<u8>().is_err() {
            return false;
        }
        parts += 1;
    }
    parts == 4
}

/// True if `host` looks like a bare hostname (`localhost`, IPv4, or dotted name with TLD).
fn is_host(host: &[u8]) -> bool {
    if host.is_empty() || host.contains(&b'/') || host.contains(&b'@') {
        return false;
    }
    if host.eq_ignore_ascii_case(b"localhost") {
        return true;
    }
    if is_ipv4(host) {
        return true;
    }
    if host[0] == b'.' || host[host.len() - 1] == b'.' || !host.contains(&b'.') {
        return false;
    }
    let mut last: &[u8] = &[];
    for label in host.split(|&b| b == b'.') {
        if label.is_empty()
            || label[0] == b'-'
            || label[label.len() - 1] == b'-'
            || !label
                .iter()
                .all(|&c| c.is_ascii_alphanumeric() || c == b'-')
        {
            return false;
        }
        last = label;
    }
    (2..=24).contains(&last.len())
        && last.iter().all(u8::is_ascii_alphabetic)
        && !is_known_source_ext(last)
}

/// If a bare `host:port[/path]` URL starts at `s` with host `[s, run_end)`, return its end.
fn bare_host_port_at(text: &str, s: usize, run_end: usize) -> Option<usize> {
    let b = text.as_bytes();
    if s >= 5 && &b[s - 5..s] == b"node:" {
        return None;
    }
    if b.get(run_end) != Some(&b':') {
        return None;
    }
    let host = &b[s..run_end];
    if !is_host(host) {
        return None;
    }
    let (port, pe) = parse_num(b, run_end + 1)?;
    if port > u32::from(u16::MAX) {
        return None;
    }
    match b.get(pe) {
        Some(b'/' | b'?' | b'#') => Some(scan_url_tail(text, pe, pe)),
        Some(&c) if c.is_ascii_alphanumeric() || c == b'_' => None,
        _ => Some(pe),
    }
}

/// After `www.`: a host with at least one more dot between non-empty labels.
fn www_host_ok(rest: &[u8]) -> bool {
    let host_len = rest
        .iter()
        .position(|c| matches!(c, b'/' | b'?' | b'#' | b':'))
        .unwrap_or(rest.len());
    let host = &rest[..host_len];
    if host.is_empty() || host[0] == b'.' || host[host.len() - 1] == b'.' || !host.contains(&b'.') {
        return false;
    }
    host.iter()
        .all(|&c| c.is_ascii_alphanumeric() || c == b'-' || c == b'.' || c >= 0x80)
}

/// Python traceback frame: `File "path", line N`, starting at the `F`.
fn python_frame(text: &str, i: usize) -> Option<Link> {
    let b = text.as_bytes();
    if !b[i..].starts_with(b"File \"") {
        return None;
    }
    let quote = i + 5;
    let ps = quote + 1;
    let pe = ps + b[ps..].iter().position(|&c| c == b'"')?;
    if pe == ps || b[ps] == b'<' || b[ps..pe].iter().any(|&c| c < b' ') {
        return None;
    }
    let after = pe + 1;
    if !b[after..].starts_with(b", line ") {
        return None;
    }
    let (line, le) = parse_num(b, after + 7)?;
    let path = text.get(ps..pe)?.to_string();
    Some(Link {
        range: quote..le,
        kind: LinkKind::FilePos {
            path,
            line: Some(line),
            col: None,
        },
    })
}

/// Parse 1..=10 decimal digits at `i` into a positive `u32`.
fn parse_num(b: &[u8], i: usize) -> Option<(u32, usize)> {
    let mut v: u64 = 0;
    let mut e = i;
    while e < b.len() && b[e].is_ascii_digit() {
        if e - i == 10 {
            return None;
        }
        v = v * 10 + u64::from(b[e] - b'0');
        e += 1;
    }
    if e == i || v == 0 {
        return None;
    }
    u32::try_from(v).ok().map(|v| (v, e))
}

#[inline]
fn ends_word(b: &[u8], i: usize) -> bool {
    i >= b.len() || !(b[i].is_ascii_alphanumeric() || b[i] == b'_')
}

/// A `:line[:col]` or `(line[,col])` suffix at `e`: `(line, col, end)`.
fn position_suffix(b: &[u8], e: usize) -> Option<(u32, Option<u32>, usize)> {
    match b.get(e)? {
        b':' => {
            let (line, le) = parse_num(b, e + 1)?;
            if !ends_word(b, le) {
                return None;
            }
            if b.get(le) == Some(&b':')
                && let Some((col, ce)) = parse_num(b, le + 1)
                && ends_word(b, ce)
            {
                return Some((line, Some(col), ce));
            }
            Some((line, None, le))
        }
        b'(' => {
            let (line, le) = parse_num(b, e + 1)?;
            match b.get(le)? {
                b')' => Some((line, None, le + 1)),
                b',' => {
                    let mut cs = le + 1;
                    if b.get(cs) == Some(&b' ') {
                        cs += 1;
                    }
                    let (col, ce) = parse_num(b, cs)?;
                    (b.get(ce) == Some(&b')')).then_some((line, Some(col), ce + 1))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// Last path component has a 1-10 char alphanumeric extension containing a letter.
fn has_ext(p: &str) -> bool {
    let comp = p.rsplit('/').next().unwrap_or(p);
    let Some(dot) = comp.rfind('.') else {
        return false;
    };
    let ext = &comp.as_bytes()[dot + 1..];
    (1..=10).contains(&ext.len())
        && ext.iter().all(u8::is_ascii_alphanumeric)
        && ext.iter().any(u8::is_ascii_alphabetic)
}

/// Shape rules shared by every path form.
fn path_base_ok(p: &str) -> bool {
    !p.is_empty()
        && !p.starts_with('-')
        && !p.starts_with("//")
        && p.chars().any(char::is_alphanumeric)
}

/// Well-known extensionless filenames that may carry a `:line` suffix.
fn is_known_extensionless_file(p: &str) -> bool {
    matches!(
        p.to_ascii_lowercase().as_str(),
        "makefile"
            | "gnumakefile"
            | "dockerfile"
            | "containerfile"
            | "jenkinsfile"
            | "rakefile"
            | "gemfile"
            | "procfile"
            | "justfile"
            | "vagrantfile"
            | "brewfile"
            | "snakefile"
            | "earthfile"
            | "tiltfile"
            | "sconstruct"
            | "sconscript"
            | "codeowners"
            | "owners"
            | "readme"
            | "license"
            | "changelog"
    )
}

/// May carry a `:line` suffix: needs a `/`, a `.ext`, or a well-known extensionless name.
fn positioned_ok(p: &str) -> bool {
    path_base_ok(p) && (p.contains('/') || has_ext(p) || is_known_extensionless_file(p))
}

/// Without a position: must clearly look like a path.
fn bare_ok(p: &str) -> bool {
    if !path_base_ok(p) {
        return false;
    }
    if p.contains('/') && has_ext(p) {
        return true;
    }
    let rest = ["./", "../", "~/", "/"]
        .iter()
        .find_map(|pre| p.strip_prefix(pre));
    rest.is_some_and(|r| r.contains('/'))
}

/// Handle a run `[s, run_end)` as a path candidate; returns where scanning resumes.
fn file_link(text: &str, s: usize, run_end: usize, out: &mut Vec<Link>) -> usize {
    let b = text.as_bytes();
    // Node internals (`node:internal/modules/...:1105:14`) are not files on disk.
    if s >= 5 && &b[s - 5..s] == b"node:" {
        return run_end;
    }
    let mut pe = run_end;
    while pe > s && b[pe - 1] == b'.' {
        pe -= 1;
    }
    let Some(path) = text.get(s..pe) else {
        return run_end;
    };
    if is_host(path.as_bytes()) {
        return run_end;
    }
    if pe == run_end
        && positioned_ok(path)
        && let Some((line, col, end)) = position_suffix(b, run_end)
    {
        out.push(Link {
            range: s..end,
            kind: LinkKind::FilePos {
                path: path.to_string(),
                line: Some(line),
                col,
            },
        });
        return end;
    }
    if bare_ok(path) {
        out.push(Link {
            range: s..pe,
            kind: LinkKind::FilePos {
                path: path.to_string(),
                line: None,
                col: None,
            },
        });
    }
    run_end
}

#[cfg(test)]
#[path = "links_tests.rs"]
mod tests;
