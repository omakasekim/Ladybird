//! Small text helpers: escape parsing for `lb send`, human output for `lb ls`.

use serde_json::Value;
use std::fmt::Write as _;

/// Interpret C-style escapes: `\n \r \t \e \a \b \0 \\ \xNN \uXXXX`. Unknown escapes are kept literally.
pub fn unescape(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'\\' || i + 1 >= b.len() {
            out.push(b[i]);
            i += 1;
            continue;
        }
        let c = b[i + 1];
        i += 2;
        match c {
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'e' | b'E' => out.push(0x1b),
            b'a' => out.push(0x07),
            b'b' => out.push(0x08),
            b'0' => out.push(0),
            b'\\' => out.push(b'\\'),
            b'x' => match hex(b, i, 2) {
                Some(v) => {
                    out.push(v as u8);
                    i += 2;
                }
                None => out.extend_from_slice(b"\\x"),
            },
            b'u' => match hex(b, i, 4).and_then(char::from_u32) {
                Some(ch) => {
                    let mut buf = [0; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                    i += 4;
                }
                None => out.extend_from_slice(b"\\u"),
            },
            other => {
                out.push(b'\\');
                out.push(other);
            }
        }
    }
    out
}

fn hex(b: &[u8], at: usize, n: usize) -> Option<u32> {
    let s = std::str::from_utf8(b.get(at..at + n)?).ok()?;
    u32::from_str_radix(s, 16).ok()
}

pub struct Style {
    pub color: bool,
}

impl Style {
    fn paint(&self, code: &str, s: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }
    fn dim(&self, s: &str) -> String {
        self.paint("2", s)
    }
    fn state(&self, state: &str) -> String {
        let code = match state {
            "working" => "33",
            "waiting" => "1;31",
            "done" => "32",
            "failed" => "31",
            _ => "2",
        };
        self.paint(code, &format!("{state:<7}"))
    }
}

/// Server strings (titles, names, labels, cwds, reasons; possibly from a remote server) with
/// control characters and bidi overrides removed, so printing them cannot drive the user's
/// terminal (docs/SECURITY.md). Newlines and tabs stay.
pub fn clean_value(v: &Value) -> Value {
    match v {
        Value::String(t) => Value::String(clean(t)),
        Value::Array(a) => Value::Array(a.iter().map(clean_value).collect()),
        Value::Object(o) => {
            Value::Object(o.iter().map(|(k, v)| (k.clone(), clean_value(v))).collect())
        }
        other => other.clone(),
    }
}

/// [`clean_value`] for one text.
pub fn clean(t: &str) -> String {
    t.chars()
        .filter(|c| {
            matches!(c, '\n' | '\t')
                || !(c.is_control()
                    || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        })
        .collect()
}

/// Text for the terminal without any control character but line ends, tabs and the colours `lb`
/// itself sets (`ESC [ digits and ; m`). The last guard: whatever a server on another computer
/// sent, printing it moves no cursor and sets no title or clipboard.
pub fn only_colours(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    let mut rest = t;
    while let Some(i) = rest.find(|c: char| c.is_control() && c != '\n' && c != '\t') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let colour = rest.strip_prefix("\x1b[").and_then(|r| {
            let n = r.find(|c: char| !c.is_ascii_digit() && c != ';')?;
            r[n..].starts_with('m').then_some(2 + n + 1)
        });
        let n = colour.unwrap_or(0);
        out.push_str(&rest[..n]);
        let skip = if n > 0 {
            n
        } else {
            rest.chars().next().map_or(0, char::len_utf8)
        };
        rest = &rest[skip..];
    }
    out.push_str(rest);
    out
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn tilde(path: &str) -> String {
    short(path, &std::env::var("HOME").unwrap_or_default())
}

/// `path` with `~` for the home folder itself, not for a neighbour whose name begins like it.
fn short(path: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    match path.strip_prefix(home) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
            format!("~{rest}")
        }
        _ => path.to_string(),
    }
}

fn layout_panes(node: &Value, out: &mut Vec<String>) {
    if let Some(p) = node.get("pane").and_then(Value::as_str) {
        out.push(p.to_string());
    } else if let Some(ch) = node.get("children").and_then(Value::as_array) {
        for c in ch {
            layout_panes(c, out);
        }
    }
}

/// Human tree of `state.get`.
pub fn render_ls(state: &Value, st: &Style) -> String {
    let state = &clean_value(state);
    let mut out = String::new();
    let empty = Vec::new();
    let sessions = state
        .get("sessions")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let panes = state.get("panes");
    if sessions.is_empty() {
        out.push_str("no sessions\n");
        return out;
    }
    for sess in sessions {
        let _ = writeln!(out, "{} {}", st.dim(s(sess, "id")), s(sess, "name"));
        let tabs = sess.get("tabs").and_then(Value::as_array).unwrap_or(&empty);
        for tab in tabs {
            let active = sess.get("active_tab").and_then(Value::as_str) == Some(s(tab, "id"));
            let _ = writeln!(
                out,
                "  {} {}{}",
                st.dim(s(tab, "id")),
                s(tab, "title"),
                if active {
                    st.dim("  (active)")
                } else {
                    String::new()
                }
            );
            let mut ids = Vec::new();
            if let Some(l) = tab.get("layout") {
                layout_panes(l, &mut ids);
            }
            for id in ids {
                let Some(p) = panes.and_then(|ps| ps.get(&id)) else {
                    continue;
                };
                let status = p.get("status");
                let state = status.map(|x| s(x, "state")).unwrap_or("idle");
                let reason = status.map(|x| s(x, "reason")).unwrap_or("");
                let label = s(p, "label");
                let agent = s(p, "agent");
                let mut line = format!("    {:<4} {}", id, st.state(state));
                if !label.is_empty() {
                    let _ = write!(line, " [{label}]");
                }
                let _ = write!(line, " {}", s(p, "title"));
                if !agent.is_empty() {
                    let _ = write!(line, " {}", st.dim(&format!("({agent})")));
                }
                let _ = write!(line, "  {}", st.dim(&tilde(s(p, "cwd"))));
                if !reason.is_empty() {
                    let _ = write!(line, "  {}", st.dim(&format!("- {reason}")));
                }
                out.push_str(line.trim_end());
                out.push('\n');
            }
        }
    }
    out
}

/// Human table of `pane.blocks`.
pub fn render_blocks(res: &Value) -> String {
    let res = &clean_value(res);
    let empty = Vec::new();
    let blocks = res
        .get("blocks")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    if blocks.is_empty() {
        return "no command blocks (shell integration not active in this pane?)\n".into();
    }
    let mut out = String::from("ID     EXIT  LINES  COMMAND\n");
    for b in blocks {
        let id = b.get("id").map(|v| v.to_string()).unwrap_or_default();
        let exit = match b.get("exit_code").and_then(Value::as_i64) {
            Some(c) => c.to_string(),
            None if b.get("output_end").is_some_and(Value::is_null) => "...".into(),
            None => "-".into(),
        };
        let start = b.get("output_start").and_then(Value::as_i64);
        let end = b.get("output_end").and_then(Value::as_i64);
        let lines = match (start, end) {
            (Some(a), Some(e)) if e >= a => (e - a).to_string(),
            _ => "-".into(),
        };
        let _ = writeln!(out, "{id:<6} {exit:<5} {lines:<6} {}", s(b, "command"));
    }
    out
}

fn is_diff_line(l: &str) -> bool {
    const PREFIXES: [&str; 16] = [
        "diff ",
        "index ",
        "--- ",
        "+++ ",
        "@@",
        " ",
        "+",
        "-",
        "\\ ",
        "new file mode",
        "deleted file mode",
        "similarity index",
        "rename ",
        "old mode",
        "new mode",
        "Binary files",
    ];
    l.is_empty() || PREFIXES.iter().any(|p| l.starts_with(p))
}

/// The first unified diff in `text`, cleaned of the prompt/noise around it.
pub fn extract_diff(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.iter().enumerate().position(|(i, l)| {
        l.starts_with("diff --git ")
            || (l.starts_with("--- ") && lines.get(i + 1).is_some_and(|n| n.starts_with("+++ ")))
    })?;
    let mut end = start;
    while end < lines.len() && is_diff_line(lines[end]) {
        end += 1;
    }
    while end > start && lines[end - 1].is_empty() {
        end -= 1;
    }
    let body = &lines[start..end];
    if !body
        .iter()
        .any(|l| l.starts_with("@@") || l.starts_with("Binary files"))
    {
        return None;
    }
    let mut out = body.join("\n");
    out.push('\n');
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_colours_get_through() {
        let kept = "a\tb\n\x1b[1;31mrot\x1b[0m 한글 \u{5d0}";
        assert_eq!(only_colours(kept), kept);
        for (bad, left) in [
            ("\x1b]0;x\x07y", "]0;xy"),
            ("\x1b[2Jx", "[2Jx"),
            ("\x1b[31", "[31"),
            ("a\rb\u{9b}2J", "ab2J"),
            ("\x1b\x1b[3m", "\x1b[3m"),
        ] {
            assert_eq!(only_colours(bad), left);
        }
    }
    use serde_json::json;

    #[test]
    fn the_home_folder_is_short() {
        assert_eq!(short("/home/ann", "/home/ann"), "~");
        assert_eq!(short("/home/ann/src/app", "/home/ann"), "~/src/app");
        assert_eq!(short("/home/ann/src", "/home/ann/"), "~/src");
        assert_eq!(short("/home/ann2/src", "/home/ann"), "/home/ann2/src");
        assert_eq!(short("/home/anna", "/home/ann"), "/home/anna");
        assert_eq!(short("/srv", ""), "/srv");
        assert_eq!(short("/srv", "/"), "/srv");
        assert_eq!(short("", "/home/ann"), "");
    }

    #[test]
    fn escapes() {
        assert_eq!(unescape(r"ls\n"), b"ls\n");
        assert_eq!(unescape(r"a\tb\\c"), b"a\tb\\c");
        assert_eq!(unescape(r"\x03\e[A"), b"\x03\x1b[A");
        assert_eq!(unescape(r"\u00e9"), "é".as_bytes());
        assert_eq!(unescape(r"\q\"), b"\\q\\");
        assert_eq!(unescape(r"\xZZ"), b"\\xZZ");
    }

    #[test]
    fn ls_tree() {
        let state = json!({
            "sessions": [{"id":"s1","name":"main","active_tab":"t1","created_at":0,"tabs":[
                {"id":"t1","title":"agents","active_pane":"p1","zoomed":null,
                 "layout":{"split":"row","ratios":[0.5,0.5],"children":[{"pane":"p1"},{"pane":"p2"}]}}]}],
            "panes": {
                "p1": {"id":"p1","label":"tests","title":"zsh","cwd":"/tmp","status":{"state":"working","reason":null}},
                "p2": {"id":"p2","label":null,"title":"claude","cwd":"/tmp","agent":"claude","status":{"state":"waiting","reason":"permission"}}
            }
        });
        let out = render_ls(&state, &Style { color: false });
        assert!(out.contains("s1 main"));
        assert!(out.contains("p1   working [tests] zsh"));
        assert!(out.contains("p2   waiting claude (claude)  /tmp  - permission"));
        assert_eq!(
            render_ls(&json!({"sessions":[]}), &Style { color: false }),
            "no sessions\n"
        );
    }

    #[test]
    fn diffs() {
        let t = "$ git diff\ndiff --git a/x b/x\nindex 1..2 100644\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n\n$ ";
        assert_eq!(
            extract_diff(t).unwrap(),
            "diff --git a/x b/x\nindex 1..2 100644\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n"
        );
        assert!(extract_diff("--- a\n+++ b\n@@ -1 +1 @@\n-x\n+y").is_some());
        assert!(extract_diff("hello\n- item\n+ other").is_none());
        assert!(extract_diff("--- not a diff\nfoo").is_none());
    }

    #[test]
    fn blocks_table() {
        let r = json!({"blocks":[{"id":1,"output_start":3,"output_end":5,"exit_code":0,"command":"ls"},
                                 {"id":2,"output_start":6,"output_end":null,"exit_code":null,"command":"make"}]});
        let out = render_blocks(&r);
        assert!(out.contains("1      0     2      ls"));
        assert!(out.contains("2      ...   -      make"));
    }
}

#[cfg(test)]
mod clean_tests {
    use super::clean_value;
    use serde_json::json;

    #[test]
    fn server_strings_lose_escapes() {
        let v = clean_value(
            &json!({"a": "x\u{1b}]52;c;aGk=\u{7}y\u{9b}2J\u{202e}z\n\tw", "b": [1, "\u{7f}"]}),
        );
        assert_eq!(v, json!({"a": "x]52;c;aGk=y2Jz\n\tw", "b": [1, ""]}));
    }
}
