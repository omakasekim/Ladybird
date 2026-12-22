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
mod tests {
    use super::*;

    fn url(text: &str, s: &str) -> Link {
        let start = text.find(s).unwrap();
        Link {
            range: start..start + s.len(),
            kind: LinkKind::Url,
        }
    }

    /// `whole` is the linked text; it must occur in `text`.
    fn fp(text: &str, whole: &str, path: &str, line: Option<u32>, col: Option<u32>) -> Link {
        let start = text.find(whole).unwrap();
        Link {
            range: start..start + whole.len(),
            kind: LinkKind::FilePos {
                path: path.to_string(),
                line,
                col,
            },
        }
    }

    fn one(text: &str, expected: Link) {
        assert_eq!(find_links(text), vec![expected], "input: {text:?}");
    }

    fn none(text: &str) {
        assert_eq!(find_links(text), vec![], "input: {text:?}");
    }

    #[test]
    fn rustc_arrow() {
        let t = "   --> src/main.rs:42:9";
        one(
            t,
            fp(t, "src/main.rs:42:9", "src/main.rs", Some(42), Some(9)),
        );
    }

    #[test]
    fn rustc_error_header_has_no_link() {
        none("error[E0425]: cannot find value `x` in this scope");
        none("warning: unused variable: `foo`");
        none("   |");
    }

    #[test]
    fn clippy_help_url() {
        let t = "   = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#needless_return";
        one(
            t,
            url(
                t,
                "https://rust-lang.github.io/rust-clippy/master/index.html#needless_return",
            ),
        );
    }

    #[test]
    fn relative_dot_path_line() {
        let t = "./a/b.ts:3";
        one(t, fp(t, t, "./a/b.ts", Some(3), None));
    }

    #[test]
    fn absolute_path_line() {
        let t = "at /abs/x.py:10 here";
        one(t, fp(t, "/abs/x.py:10", "/abs/x.py", Some(10), None));
    }

    #[test]
    fn home_path_line_col() {
        let t = "~/x/y.go:7:2";
        one(t, fp(t, t, "~/x/y.go", Some(7), Some(2)));
    }

    #[test]
    fn trailing_colon_not_included() {
        let t = "src/a.rs:3: something broke";
        one(t, fp(t, "src/a.rs:3", "src/a.rs", Some(3), None));
    }

    #[test]
    fn tsc_paren_line_col() {
        let t = "src/app.ts(12,5): error TS2322: Type 'x' is not assignable";
        one(
            t,
            fp(t, "src/app.ts(12,5)", "src/app.ts", Some(12), Some(5)),
        );
    }

    #[test]
    fn msvc_paren_line_only_and_spaced_col() {
        let t = r"main.cpp(12): warning C4996";
        one(t, fp(t, "main.cpp(12)", "main.cpp", Some(12), None));
        let t = "src/app.ts(12, 5)";
        one(t, fp(t, t, "src/app.ts", Some(12), Some(5)));
    }

    #[test]
    fn python_traceback() {
        let t = r#"  File "src/x.py", line 12, in <module>"#;
        one(
            t,
            fp(t, r#""src/x.py", line 12"#, "src/x.py", Some(12), None),
        );
    }

    #[test]
    fn python_traceback_path_with_spaces() {
        let t = r#"  File "/Users/me/My Project/app.py", line 3, in main"#;
        one(
            t,
            fp(
                t,
                r#""/Users/me/My Project/app.py", line 3"#,
                "/Users/me/My Project/app.py",
                Some(3),
                None,
            ),
        );
    }

    #[test]
    fn python_stdin_is_not_a_file() {
        none(r#"  File "<stdin>", line 1, in <module>"#);
    }

    #[test]
    fn node_at_path() {
        let t = "    at /Users/x/a.js:3:15";
        one(
            t,
            fp(t, "/Users/x/a.js:3:15", "/Users/x/a.js", Some(3), Some(15)),
        );
    }

    #[test]
    fn node_at_fn_paren_path() {
        let t = "    at Object.<anonymous> (/Users/x/a.js:3:15)";
        one(
            t,
            fp(t, "/Users/x/a.js:3:15", "/Users/x/a.js", Some(3), Some(15)),
        );
    }

    #[test]
    fn node_internal_is_skipped() {
        none("    at Module._compile (node:internal/modules/cjs/loader:1105:14)");
    }

    #[test]
    fn grep_line_then_text() {
        let t = "src/lib.rs:12:fn main() {";
        one(t, fp(t, "src/lib.rs:12", "src/lib.rs", Some(12), None));
    }

    #[test]
    fn rg_with_column() {
        let t = "src/lib.rs:12:5:fn main() {";
        one(t, fp(t, "src/lib.rs:12:5", "src/lib.rs", Some(12), Some(5)));
    }

    #[test]
    fn grep_text_starting_with_digits_is_not_a_column() {
        let t = "notes.txt:4:42abc";
        one(t, fp(t, "notes.txt:4", "notes.txt", Some(4), None));
    }

    #[test]
    fn pytest_failure() {
        let t = "tests/test_x.py:12: AssertionError";
        one(
            t,
            fp(t, "tests/test_x.py:12", "tests/test_x.py", Some(12), None),
        );
    }

    #[test]
    fn go_compiler() {
        let t = "./main.go:7:2: undefined: foo";
        one(t, fp(t, "./main.go:7:2", "./main.go", Some(7), Some(2)));
    }

    #[test]
    fn eslint_position_without_path() {
        none("  12:5  error  'x' is defined but never used  no-unused-vars");
    }

    #[test]
    fn extension_only_file_with_line() {
        let t = "Cargo.toml:12";
        one(t, fp(t, t, "Cargo.toml", Some(12), None));
    }

    #[test]
    fn bare_paths() {
        let t = "modified: src/lib.rs";
        one(t, fp(t, "src/lib.rs", "src/lib.rs", None, None));
        let t = "see ./README.md for details";
        one(t, fp(t, "./README.md", "./README.md", None, None));
        let t = "ls /usr/local/bin";
        one(t, fp(t, "/usr/local/bin", "/usr/local/bin", None, None));
        let t = "cd ~/code/ladybird";
        one(t, fp(t, "~/code/ladybird", "~/code/ladybird", None, None));
    }

    #[test]
    fn bare_path_sentence_period_trimmed() {
        let t = "Edit src/lib.rs.";
        one(t, fp(t, "src/lib.rs", "src/lib.rs", None, None));
    }

    #[test]
    fn bare_non_paths() {
        none("cd /usr");
        none("and/or");
        none("2024/01/02");
        none("1/2.5 of the way");
        none("main.rs");
        none("// TODO: fix");
        none("git://github.com/a/b");
    }

    #[test]
    fn surrounding_quotes_brackets_backticks() {
        let t = "`src/a.rs:3`";
        one(t, fp(t, "src/a.rs:3", "src/a.rs", Some(3), None));
        let t = "'src/a.rs'";
        one(t, fp(t, "src/a.rs", "src/a.rs", None, None));
        let t = "\"./x/y.md\"";
        one(t, fp(t, "./x/y.md", "./x/y.md", None, None));
        let t = "[src/a.rs:9:1]";
        one(t, fp(t, "src/a.rs:9:1", "src/a.rs", Some(9), Some(1)));
    }

    #[test]
    fn url_basic_schemes() {
        let t = "open http://example.com now";
        one(t, url(t, "http://example.com"));
        let t = "ftp://files.example.org/pub/x.tar.gz";
        one(t, url(t, t));
        let t = "ssh://git@host:2222/repo";
        one(t, url(t, t));
        let t = "write to mailto:me@example.com.";
        one(t, url(t, "mailto:me@example.com"));
        let t = "HTTPS://EXAMPLE.COM/A";
        one(t, url(t, t));
    }

    #[test]
    fn url_trailing_punctuation() {
        let t = "see https://a.b/c.";
        one(t, url(t, "https://a.b/c"));
        let t = "https://a.b/c, and https://d.e/f; ok?";
        assert_eq!(
            find_links(t),
            vec![url(t, "https://a.b/c"), url(t, "https://d.e/f")]
        );
        let t = "Done: https://a.b/x?y=1!";
        one(t, url(t, "https://a.b/x?y=1"));
    }

    #[test]
    fn url_balanced_parens_kept() {
        let t = "https://en.wikipedia.org/wiki/Rust_(programming_language)";
        one(t, url(t, t));
        let t = "(see https://en.wikipedia.org/wiki/Rust_(programming_language))";
        one(
            t,
            url(
                t,
                "https://en.wikipedia.org/wiki/Rust_(programming_language)",
            ),
        );
    }

    #[test]
    fn url_unbalanced_closer_stripped() {
        let t = "(see https://a.b/c)";
        one(t, url(t, "https://a.b/c"));
        let t = "[https://a.b/c]";
        one(t, url(t, "https://a.b/c"));
        let t = "{https://a.b/c}.";
        one(t, url(t, "https://a.b/c"));
    }

    #[test]
    fn markdown_link() {
        let t = "[x](https://a.b/c)";
        one(t, url(t, "https://a.b/c"));
    }

    #[test]
    fn url_stops_at_quotes_and_angles() {
        let t = r#"href="https://a.b/c">x</a>"#;
        one(t, url(t, "https://a.b/c"));
        let t = "<https://a.b/c>";
        one(t, url(t, "https://a.b/c"));
        let t = "'https://a.b/c'";
        one(t, url(t, "https://a.b/c"));
    }

    #[test]
    fn bare_www() {
        let t = "visit www.example.com/path?q=1.";
        one(t, url(t, "www.example.com/path?q=1"));
        none("www.");
        none("www.x");
        none("awww.example.com");
    }

    #[test]
    fn file_url_is_url_not_file() {
        let t = "file:///Users/x/a.rs:3";
        one(t, url(t, t));
    }

    #[test]
    fn scheme_only_is_not_a_url() {
        none("http://");
        none("https://.");
    }

    #[test]
    fn versions_times_ports_words() {
        none("version 1.2.3");
        none("v1.2.3:4");
        none("at 12:30:45");
        none("hello world");
        none("a:b");
        none("key:value pairs");
        none("std::io::Result<()>");
        none("ratio 3:2");
    }

    #[test]
    fn bare_host_port_urls() {
        for (t, want) in [
            ("example.com:443", "example.com:443"),
            ("localhost:8080", "localhost:8080"),
            ("Localhost:3000", "Localhost:3000"),
            ("api.example.co.uk:8443/path", "api.example.co.uk:8443/path"),
            ("127.0.0.1:3000", "127.0.0.1:3000"),
            ("listening on 127.0.0.1:8080", "127.0.0.1:8080"),
            ("http server at localhost:3000", "localhost:3000"),
            (
                "api.example.co.uk:8443/path?a=1&b=2#frag",
                "api.example.co.uk:8443/path?a=1&b=2#frag",
            ),
            (
                "api.example.co.uk:8443/wiki/Rust_(lang)",
                "api.example.co.uk:8443/wiki/Rust_(lang)",
            ),
            ("(example.com:443)", "example.com:443"),
            (
                "(api.example.co.uk:8443/path)",
                "api.example.co.uk:8443/path",
            ),
            (
                "(api.example.co.uk:8443/wiki/Rust_(lang))",
                "api.example.co.uk:8443/wiki/Rust_(lang)",
            ),
            ("see example.com:443.", "example.com:443"),
            (
                "see api.example.co.uk:8443/path, ok?",
                "api.example.co.uk:8443/path",
            ),
            ("see localhost:8080: something", "localhost:8080"),
            ("example.com:65535", "example.com:65535"),
            ("127.0.0.1:3000/", "127.0.0.1:3000/"),
            ("見てexample.com:443。", "example.com:443"),
            ("파일localhost:8080을", "localhost:8080"),
            ("open http://example.com:443/x", "http://example.com:443/x"),
        ] {
            one(t, url(t, want));
        }
        none("example.com:0");
        none("example.com:99999");
        none("999.999.999.999:80");
        none("1.2.3:80");
        none("localhost:3000abc");
        none("example.com");
    }

    #[test]
    fn files_with_line_not_confused_with_hosts() {
        for (t, path, line, col) in [
            ("src/main.rs:42", "src/main.rs", Some(42), None),
            ("Makefile:12", "Makefile", Some(12), None),
            ("foo.py:3:5", "foo.py", Some(3), Some(5)),
            ("./a.b:10", "./a.b", Some(10), None),
            ("foo.rs:42:9", "foo.rs", Some(42), Some(9)),
            ("script.sh:2", "script.sh", Some(2), None),
            ("data.json:10", "data.json", Some(10), None),
            ("config.toml:1", "config.toml", Some(1), None),
            ("config.yaml:3", "config.yaml", Some(3), None),
            ("config.yml:3", "config.yml", Some(3), None),
            ("Cargo.lock:99", "Cargo.lock", Some(99), None),
            ("README.md:5", "README.md", Some(5), None),
            ("notes.txt:1", "notes.txt", Some(1), None),
            ("a.c:4", "a.c", Some(4), None),
            ("a.h:4", "a.h", Some(4), None),
            ("a.go:7", "a.go", Some(7), None),
            ("a.js:12", "a.js", Some(12), None),
            ("a.ts:12", "a.ts", Some(12), None),
            ("src/example.com:42", "src/example.com", Some(42), None),
            ("./example.com:42", "./example.com", Some(42), None),
        ] {
            one(t, fp(t, t, path, line, col));
        }
    }

    #[test]
    fn invalid_numbers_fall_back() {
        let t = "src/a.rs:0";
        one(t, fp(t, "src/a.rs", "src/a.rs", None, None));
        let t = "src/a.rs:99999999999";
        one(t, fp(t, "src/a.rs", "src/a.rs", None, None));
        let t = "src/a.rs:4294967296";
        one(t, fp(t, "src/a.rs", "src/a.rs", None, None));
        let t = "src/a.rs:4294967295";
        one(t, fp(t, t, "src/a.rs", Some(u32::MAX), None));
        let t = "src/a.rs:3:0";
        one(t, fp(t, "src/a.rs:3", "src/a.rs", Some(3), None));
        none("a.rs:12abc");
    }

    #[test]
    fn dashes_and_dots() {
        none("-foo.rs:3");
        none("--> ");
        none("...:3");
        none("...");
        none("../:3");
    }

    #[test]
    fn cjk_around_paths() {
        let t = "에러: src/main.rs:3:1 에서 발생";
        one(t, fp(t, "src/main.rs:3:1", "src/main.rs", Some(3), Some(1)));
        let t = "错误 ./a/b.rs:2 发生";
        one(t, fp(t, "./a/b.rs:2", "./a/b.rs", Some(2), None));
        let t = "（src/lib.rs:7）";
        one(t, fp(t, "src/lib.rs:7", "src/lib.rs", Some(7), None));
        let t = "ファイル「~/文書/メモ.md」";
        one(t, fp(t, "~/文書/メモ.md", "~/文書/メモ.md", None, None));
        let t = "링크 https://example.com/경로。다음";
        one(t, url(t, "https://example.com/경로"));
    }

    #[test]
    fn cjk_glued_to_paths() {
        let t = "파일src/main.rs:10을";
        one(t, fp(t, "src/main.rs:10", "src/main.rs", Some(10), None));
        let t = "見てsrc/lib.rs:5です";
        one(t, fp(t, "src/lib.rs:5", "src/lib.rs", Some(5), None));
        let t = "路径/tmp/a.txt。";
        one(t, fp(t, "/tmp/a.txt", "/tmp/a.txt", None, None));
        let t = "src/main.rs을";
        one(t, fp(t, "src/main.rs", "src/main.rs", None, None));
        let t = "src/lib.rsです";
        one(t, fp(t, "src/lib.rs", "src/lib.rs", None, None));
        let t = "src/lib.rsの解説";
        one(t, fp(t, "src/lib.rs", "src/lib.rs", None, None));
        let t = "「/tmp/a.txt」";
        one(t, fp(t, "/tmp/a.txt", "/tmp/a.txt", None, None));
        let t = "ａｂｃsrc/main.rs:10ｚ";
        one(t, fp(t, "src/main.rs:10", "src/main.rs", Some(10), None));
        let t = "파일/tmp/a.txt！";
        one(t, fp(t, "/tmp/a.txt", "/tmp/a.txt", None, None));
    }

    #[test]
    fn cjk_path_components() {
        for (t, whole, path, line) in [
            (
                "파일src/main.rs:10을",
                "src/main.rs:10",
                "src/main.rs",
                Some(10),
            ),
            (
                "見てsrc/lib.rs:5です",
                "src/lib.rs:5",
                "src/lib.rs",
                Some(5),
            ),
            ("路径/tmp/a.txt。", "/tmp/a.txt", "/tmp/a.txt", None),
            (
                "ファイル「~/文書/メモ.md」",
                "~/文書/メモ.md",
                "~/文書/メモ.md",
                None,
            ),
            (
                "「./資料/a.png」を見て",
                "./資料/a.png",
                "./資料/a.png",
                None,
            ),
            ("/tmp/a.txtです", "/tmp/a.txt", "/tmp/a.txt", None),
            ("/tmp/café.txt", "/tmp/café.txt", "/tmp/café.txt", None),
            ("文書/メモ.md", "文書/メモ.md", "文書/メモ.md", None),
            (
                "~/문서/메모.md:3을",
                "~/문서/메모.md:3",
                "~/문서/메모.md",
                Some(3),
            ),
            ("見て 文書/メモ.md を", "文書/メモ.md", "文書/メモ.md", None),
            (
                "/home/佐々木/a.rs:2",
                "/home/佐々木/a.rs:2",
                "/home/佐々木/a.rs",
                Some(2),
            ),
            (
                "src/main.rs:10을",
                "src/main.rs:10",
                "src/main.rs",
                Some(10),
            ),
            (
                "./資料/图片/a.png、次",
                "./資料/图片/a.png",
                "./資料/图片/a.png",
                None,
            ),
            (
                "~/文書/src/a.rs:1",
                "~/文書/src/a.rs:1",
                "~/文書/src/a.rs",
                Some(1),
            ),
        ] {
            one(t, fp(t, whole, path, line, None));
        }
        // Fullwidth punctuation is never part of a path.
        none("~/文書・メモ.md");
        let t = "【./a/b.rs:4】";
        one(t, fp(t, "./a/b.rs:4", "./a/b.rs", Some(4), None));
        // CJK glued to ASCII within one component ends the path.
        let t = "./a/b文書.md";
        one(t, fp(t, "./a/b", "./a/b", None, None));
        none("文書");
        none("文書/");
    }

    #[test]
    fn char_range_with_cjk_components() {
        let t = "ファイル「~/文書/メモ.md」";
        let l = &find_links(t)[0];
        assert_eq!(&t[l.range.clone()], "~/文書/メモ.md");
        assert_eq!(char_range(t, &l.range), 5..15);
        let t = "「./資料/a.png」を見て";
        let l = &find_links(t)[0];
        assert_eq!(char_range(t, &l.range), 1..11);
    }

    #[test]
    fn latin_non_ascii_paths_preserved() {
        let t = "/tmp/café.txt";
        one(t, fp(t, "/tmp/café.txt", "/tmp/café.txt", None, None));
        let t = "at /tmp/café.txt:12 here";
        one(
            t,
            fp(t, "/tmp/café.txt:12", "/tmp/café.txt", Some(12), None),
        );
        let t = "src/naïve.rs:3";
        one(t, fp(t, "src/naïve.rs:3", "src/naïve.rs", Some(3), None));
        let t = "über/straße.py:7";
        one(
            t,
            fp(t, "über/straße.py:7", "über/straße.py", Some(7), None),
        );
    }

    #[test]
    fn char_range_with_wide_cjk_glued() {
        let t = "파일src/main.rs:10을";
        let l = &find_links(t)[0];
        assert_eq!(&t[l.range.clone()], "src/main.rs:10");
        assert_eq!(char_range(t, &l.range), 2..16);
        // Display columns (2 cells per Hangul char): "파일" occupies cols 0..4.
        let mut col = 0usize;
        let mut cols = Vec::new();
        for ch in t.chars() {
            for _ in 0..ch.len_utf8() {
                cols.push(col);
            }
            col += unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        }
        assert_eq!(cols[l.range.start], 4);
        assert_eq!(cols[l.range.end - 1], 17);
    }

    #[test]
    fn mixed_line_sorted_non_overlapping() {
        let t = "src/a.rs:1:2 see https://x.y/z and ./b/c.ts(3,4) or lib/d.py";
        let links = find_links(t);
        assert_eq!(
            links,
            vec![
                fp(t, "src/a.rs:1:2", "src/a.rs", Some(1), Some(2)),
                url(t, "https://x.y/z"),
                fp(t, "./b/c.ts(3,4)", "./b/c.ts", Some(3), Some(4)),
                fp(t, "lib/d.py", "lib/d.py", None, None),
            ]
        );
        for w in links.windows(2) {
            assert!(w[0].range.end <= w[1].range.start);
        }
    }

    #[test]
    fn empty_and_whitespace() {
        none("");
        none("     ");
        none("\t\u{3000}");
    }

    #[test]
    fn char_range_maps_bytes_to_chars() {
        let t = "에러: src/main.rs:3";
        let l = &find_links(t)[0];
        assert_eq!(char_range(t, &l.range), 4..17);
        assert_eq!(char_range("abc", &(1..3)), 1..3);
    }

    #[test]
    fn timing_budget() {
        let line = "   --> src/main.rs:42:9 warning: see https://example.com/a_(b) and ./x/y.ts(3,4) at 12:30:45 v1.2.3 ok";
        let mut line = line.to_string();
        while line.len() < 120 {
            line.push(' ');
        }
        let t0 = std::time::Instant::now();
        let mut total = 0;
        for _ in 0..10_000 {
            total += find_links(std::hint::black_box(&line)).len();
        }
        assert_eq!(total, 30_000);
        assert!(
            t0.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            t0.elapsed()
        );
    }
}
