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
                Some(ch) if ch.is_alphabetic() => {}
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

/// End of the run of path characters starting at `s`.
fn scan_run(text: &str, s: usize) -> usize {
    let b = text.as_bytes();
    let mut e = s;
    while e < b.len() {
        let c = b[e];
        if c < 0x80 {
            if !is_path_byte(c) {
                break;
            }
            e += 1;
        } else {
            match char_at(text, e) {
                Some(ch) if ch.is_alphabetic() => e += ch.len_utf8(),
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
    while end > body {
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
    if end == body {
        return None;
    }
    if www && !www_host_ok(&b[body..end]) {
        return None;
    }
    Some(end)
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

/// May carry a `:line` suffix: needs a `/` or a `.ext`.
fn positioned_ok(p: &str) -> bool {
    path_base_ok(p) && (p.contains('/') || has_ext(p))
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
        none("listening on 127.0.0.1:8080");
        none("http server at localhost:3000");
        none("hello world");
        none("a:b");
        none("key:value pairs");
        none("std::io::Result<()>");
        none("ratio 3:2");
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
