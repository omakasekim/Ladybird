//! Opening files and URLs: one implementation and one policy for the GUI (clicked links, file
//! hints) and `lb open` (docs/SECURITY.md "Links").
//!
//! - [`handler_template`]: the `open_handler` setting, else a template from `$VISUAL`/`$EDITOR`.
//! - [`file_argv`]: argv for a local file. The system opener (`open {file}`) never runs code
//!   ([`system_open_argv`]); other templates are split into words before `{file}`, `{line}` and
//!   `{col}` are filled ([`expand`]), and the path never reads as an option.
//! - [`url_action`]: only `http`, `https` and `mailto` reach [`url_opener_argv`]; `file://` is a
//!   local path; everything else is copied (or refused by `lb open`).
//! - [`split_location`]: `path:line:col`, `path(line,col)`.
//!
//! No process is spawned here; callers run the argv directly, never through a shell.

/// Default `open_handler` template from `$VISUAL` / `$EDITOR` values.
///
/// The caller passes environment values in; this function does not read the
/// environment. GUI-capable editors receive a line-aware template preserving
/// the full command string (including path and extra arguments). Terminal
/// editors (e.g. `vim`, `nvim`, `nano`, `emacs`, `hx`, `helix`, `micro`, `kak`)
/// and unset/empty values fall back to `"open {file}"`. `visual` wins over
/// `editor` when it is GUI-capable.
pub fn default_handler(visual: Option<&str>, editor: Option<&str>) -> String {
    if let Some(v) = visual
        && let Some(template) = gui_editor_template(v)
    {
        return template;
    }
    if let Some(e) = editor
        && let Some(template) = gui_editor_template(e)
    {
        return template;
    }
    "open {file}".to_string()
}

fn gui_editor_template(raw: &str) -> Option<String> {
    let cmd = raw.trim();
    if cmd.is_empty() {
        return None;
    }
    let words = split_shell_words(cmd);
    let first = words.first()?;
    if first.is_empty() {
        return None;
    }
    let basename = first.rsplit(['/', '\\']).next().unwrap_or(first.as_str());
    match basename {
        "code" | "code-insiders" | "cursor" | "windsurf" | "codium" => {
            Some(format!("{cmd} -g {{file}}:{{line}}:{{col}}"))
        }
        "zed" | "zeditor" | "subl" | "sublime_text" => {
            Some(format!("{cmd} {{file}}:{{line}}:{{col}}"))
        }
        "mate" => Some(format!("{cmd} -l {{line}} {{file}}")),
        "idea" | "goland" | "rustrover" | "pycharm" | "webstorm" | "clion" | "fleet" => {
            Some(format!("{cmd} --line {{line}} {{file}}"))
        }
        "nova" => Some(format!("{cmd} open {{file}} -l {{line}}")),
        "bbedit" => Some(format!("{cmd} +{{line}} {{file}}")),
        _ => None,
    }
}

/// Expand a command template into an argv vector.
///
/// The template is split shell-like (whitespace, single and double quotes,
/// backslash escapes) *before* substitution, then `{file}`, `{line}`, and
/// `{col}` are substituted inside each word in a single pass so a path with
/// spaces or shell metacharacters stays a single argument and cannot inject
/// arguments or trigger double substitution. Missing `line` and `col` default
/// to `"1"`. Returns `None` if the template produces no words.
pub fn expand(
    template: &str,
    file: &str,
    line: Option<u32>,
    col: Option<u32>,
) -> Option<Vec<String>> {
    let words = split_shell_words(template);
    if words.is_empty() {
        return None;
    }
    let line_str = line.unwrap_or(1).to_string();
    let col_str = col.unwrap_or(1).to_string();
    Some(
        words
            .into_iter()
            .map(|w| substitute_placeholders(&w, file, &line_str, &col_str))
            .collect(),
    )
}

/// Split a command line into words like a shell does (quotes and backslashes, nothing expanded).
pub fn split_shell_words(input: &str) -> Vec<String> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Quote {
        None,
        Single,
        Double,
    }

    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut quote = Quote::None;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        match quote {
            Quote::None => match c {
                '\'' => {
                    quote = Quote::Single;
                    in_word = true;
                }
                '"' => {
                    quote = Quote::Double;
                    in_word = true;
                }
                '\\' => {
                    in_word = true;
                    if let Some(next) = chars.next() {
                        current.push(next);
                    } else {
                        current.push('\\');
                    }
                }
                c if c.is_whitespace() => {
                    if in_word {
                        words.push(std::mem::take(&mut current));
                        in_word = false;
                    }
                }
                _ => {
                    current.push(c);
                    in_word = true;
                }
            },
            Quote::Single => {
                if c == '\'' {
                    quote = Quote::None;
                } else {
                    current.push(c);
                }
            }
            Quote::Double => match c {
                '"' => quote = Quote::None,
                '\\' => match chars.peek().copied() {
                    Some(next @ ('"' | '\\' | '$' | '`')) => {
                        chars.next();
                        current.push(next);
                    }
                    Some('\n') => {
                        chars.next();
                    }
                    _ => current.push('\\'),
                },
                _ => current.push(c),
            },
        }
    }

    if in_word {
        words.push(current);
    }

    words
}

fn substitute_placeholders(word: &str, file: &str, line: &str, col: &str) -> String {
    let mut out = String::with_capacity(word.len());
    let mut rest = word;
    while let Some(pos) = rest.find('{') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        if let Some(tail) = after.strip_prefix("{file}") {
            out.push_str(file);
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("{line}") {
            out.push_str(line);
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("{col}") {
            out.push_str(col);
            rest = tail;
        } else {
            out.push('{');
            rest = &after[1..];
        }
    }
    out.push_str(rest);
    out
}

/// Resolve a detected link target against `cwd` and `home` lexically (no
/// filesystem access).
///
/// - Absolute paths (`/...`) stay absolute.
/// - `"~"` and `"~/..."` expand with `home` (when non-empty).
/// - Relative paths join `cwd`.
/// - `.` and `..` segments are normalized lexically.
pub fn resolve(target: &str, cwd: &str, home: &str) -> String {
    let joined = if target.starts_with('/') {
        target.to_string()
    } else if let Some(rest) = target.strip_prefix("~/") {
        if home.is_empty() {
            target.to_string()
        } else {
            format!("{home}/{rest}")
        }
    } else if target == "~" {
        if home.is_empty() {
            target.to_string()
        } else {
            home.to_string()
        }
    } else if cwd.is_empty() {
        target.to_string()
    } else {
        format!("{cwd}/{target}")
    };

    normalize_lexical(&joined)
}

fn normalize_lexical(path: &str) -> String {
    let is_abs = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if let Some(&last) = parts.last()
                    && last != ".."
                {
                    parts.pop();
                } else if !is_abs {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }

    if is_abs {
        if parts.is_empty() {
            "/".to_string()
        } else {
            format!("/{}", parts.join("/"))
        }
    } else if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

/// Parse a trailing line/column location from a path.
///
/// Supported forms:
/// - `path:line:col` → `(path, Some(line), Some(col))`
/// - `path:line` → `(path, Some(line), None)`
/// - `path(line,col)` → `(path, Some(line), Some(col))`
/// - `path(line)` → `(path, Some(line), None)`
///
/// URLs (e.g. `http://x:80`) and paths without a valid trailing location are
/// returned unchanged with `(None, None)`.
pub fn split_location(s: &str) -> (&str, Option<u32>, Option<u32>) {
    if is_url(s) || s.contains("://") {
        return (s, None, None);
    }

    // Check `path(line,col)` or `path(line)`.
    if let Some(without_close) = s.strip_suffix(')')
        && let Some(open_idx) = without_close.rfind('(')
    {
        let path = &s[..open_idx];
        let inside = &without_close[open_idx + 1..];
        if !path.is_empty() {
            if let Some((l_str, c_str)) = inside.split_once(',') {
                if let (Some(line), Some(col)) = (
                    parse_u32_digits(l_str),
                    parse_u32_digits(c_str.trim_ascii_start()),
                ) {
                    return (path, Some(line), Some(col));
                }
            } else if let Some(line) = parse_u32_digits(inside) {
                return (path, Some(line), None);
            }
        }
    }

    // Check `path:line:col` or `path:line`.
    if let Some((before_last, last)) = s.rsplit_once(':')
        && let Some(last_num) = parse_u32_digits(last)
    {
        if let Some((before_prev, prev)) = before_last.rsplit_once(':')
            && !before_prev.is_empty()
            && let Some(prev_num) = parse_u32_digits(prev)
        {
            return (before_prev, Some(prev_num), Some(last_num));
        }
        if !before_last.is_empty() {
            return (before_last, Some(last_num), None);
        }
    }

    (s, None, None)
}

fn parse_u32_digits(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u32>().ok()
}

/// Return `true` if `s` uses a URL scheme opened with the system handler
/// (`http`, `https`, `file`, `mailto`, `ssh`, `ftp`).
pub fn is_url(s: &str) -> bool {
    let Some((scheme, rest)) = s.split_once(':') else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    if scheme.eq_ignore_ascii_case("mailto") {
        true
    } else if scheme.eq_ignore_ascii_case("http")
        || scheme.eq_ignore_ascii_case("https")
        || scheme.eq_ignore_ascii_case("file")
        || scheme.eq_ignore_ascii_case("ssh")
        || scheme.eq_ignore_ascii_case("ftp")
    {
        rest.starts_with("//")
    } else {
        false
    }
}

/// Shell-quote a path for pasting into a POSIX shell.
///
/// Leaves `s` bare when it is non-empty and contains only bytes in
/// `[A-Za-z0-9_./:@%+=,-]`; otherwise wraps it in single quotes, escaping any
/// embedded `'` as `'\''`.
pub fn shell_quote(s: &str) -> String {
    // A leading `=` is zsh's `=cmd` path expansion, so such words are quoted too.
    if !s.is_empty() && !s.starts_with('=') && s.bytes().all(is_shell_safe) {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

fn is_shell_safe(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'_' | b'.' | b'/' | b':' | b'@' | b'%' | b'+' | b'=' | b',' | b'-'
        )
}

/// What clicking a URL may do (docs/SECURITY.md, "Links"). Program output chooses OSC 8 targets,
/// so only `http`, `https` and `mailto` reach the system opener; `file://` becomes a local path
/// (and goes through [`launches_code`]); a bare `www.` link gets `https://`. Every other scheme
/// (custom app schemes, `javascript:`, `smb:`, `ssh:`, `ftp:`, ...) is only copied.
#[derive(Debug, PartialEq, Eq)]
pub enum UrlAction {
    Open(String),
    File(String),
    Copy(String),
}

pub fn url_action(u: &str) -> UrlAction {
    let u = u.trim();
    if u.len() > 4 && u[..4].eq_ignore_ascii_case("www.") {
        return UrlAction::Open(format!("https://{u}"));
    }
    let Some((scheme, rest)) = u.split_once(':') else {
        return UrlAction::Copy(u.to_string());
    };
    let safe = !u.bytes().any(|b| b.is_ascii_control() || b == b' ');
    // Bare `host:port[/path]` (lb_term link detection reports these as URLs): http.
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if safe
        && !scheme.is_empty()
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && (scheme.contains('.') || scheme.eq_ignore_ascii_case("localhost"))
        && (1..=5).contains(&digits)
        && rest[..digits]
            .parse::<u32>()
            .is_ok_and(|p| (1..=65535).contains(&p))
        && rest[digits..]
            .bytes()
            .next()
            .is_none_or(|b| matches!(b, b'/' | b'?' | b'#'))
    {
        return UrlAction::Open(format!("http://{u}"));
    }
    if safe
        && (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        && rest.starts_with("//")
        && rest.len() > 2
    {
        return UrlAction::Open(u.to_string());
    }
    if safe && scheme.eq_ignore_ascii_case("mailto") && !rest.is_empty() {
        return UrlAction::Open(u.to_string());
    }
    if scheme.eq_ignore_ascii_case("file")
        && let Some(after) = rest.strip_prefix("//")
        && let Some(i) = after.find('/')
    {
        return UrlAction::File(after[i..].to_string());
    }
    UrlAction::Copy(u.to_string())
}

/// True when the system opener would run, install or load this file rather than show it:
/// app bundles, scripts the system executes (`.command`, `.tool`, Python Launcher, AppleScript,
/// Automator), installers, plug-ins, Internet location files, and any file with an execute bit
/// (macOS `open` runs those in a terminal). Such files are revealed in Finder instead.
pub fn launches_code(path: &str, executable_file: bool) -> bool {
    const EXT: &[&str] = &[
        "app",
        "command",
        "tool",
        "terminal",
        "workflow",
        "action",
        "pkg",
        "mpkg",
        "scpt",
        "scptd",
        "applescript",
        "jar",
        "prefpane",
        "saver",
        "webloc",
        "inetloc",
        "fileloc",
        "url",
        "shortcut",
        "osax",
        "kext",
        "plugin",
        "bundle",
        "py",
        "pyw",
        "pyc",
        "sh",
        "zsh",
        "bash",
        "csh",
        "ksh",
        "pl",
        "rb",
        "php",
        "js",
        "jxa",
        "mobileconfig",
        "dylib",
        "qlgenerator",
        "mdimporter",
        "service",
        "wflow",
        "xpc",
        "systemextension",
        "appex",
        "dext",
        "ipa",
    ];
    if executable_file {
        return true;
    }
    let name = path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path);
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| EXT.iter().any(|e| e.eq_ignore_ascii_case(ext)))
}

/// argv for the system opener (`open`) on a local path: code-launching files open as text
/// (`open -t`, never executed), bundles are revealed in Finder (`open -R`), anything else opens
/// normally. The path never reads as an option.
pub fn system_open_argv(path: &str, is_dir: bool, executable_file: bool) -> Vec<String> {
    let p = not_an_option(path);
    let risky = launches_code(path, executable_file && !is_dir);
    let mut v = vec!["open".to_string()];
    match (risky, is_dir) {
        (true, true) => v.push("-R".into()),
        (true, false) => v.push("-t".into()),
        _ => {}
    }
    v.push(p);
    v
}

/// A path that cannot be read as an option by the opener (`-a` → `./-a`).
pub fn not_an_option(path: &str) -> String {
    if path.starts_with('-') {
        format!("./{path}")
    } else {
        path.to_string()
    }
}

/// The template for opening files: the `open_handler` setting when it is set and not blank,
/// else [`default_handler`] from `$VISUAL` / `$EDITOR` (passed in, not read here).
pub fn handler_template(
    configured: Option<&str>,
    visual: Option<&str>,
    editor: Option<&str>,
) -> String {
    match configured.filter(|t| !t.trim().is_empty()) {
        Some(t) => t.to_string(),
        None => default_handler(visual, editor),
    }
}

/// argv that opens the local file `path` with `template` (from [`handler_template`]).
///
/// The plain system opener (`open {file}`) goes through [`system_open_argv`], so apps, scripts
/// and executables are shown or revealed, never run; `is_dir` / `executable_file` describe the
/// file (see [`file_kind`]). Any other template is expanded with the path made option-safe.
/// `None` when the template has no words.
pub fn file_argv(
    template: &str,
    path: &str,
    line: Option<u32>,
    col: Option<u32>,
    is_dir: bool,
    executable_file: bool,
) -> Option<Vec<String>> {
    if template.trim() == "open {file}" {
        return Some(system_open_argv(path, is_dir, executable_file));
    }
    expand(template, &not_an_option(path), line, col)
}

/// `(is_dir, executable_file)` for [`file_argv`]. A missing file is neither.
pub fn file_kind(path: &str) -> (bool, bool) {
    let meta = std::fs::metadata(path).ok();
    let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
    #[cfg(unix)]
    let exec = {
        use std::os::unix::fs::PermissionsExt;
        meta.as_ref()
            .is_some_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    #[cfg(not(unix))]
    let exec = false;
    (is_dir, exec)
}

/// argv that opens a URL already approved by [`url_action`] with the desktop's default
/// handler (no shell parsing; on Windows no console window).
pub fn url_opener_argv(url: &str) -> Vec<String> {
    #[cfg(windows)]
    return vec![
        "rundll32".to_string(),
        "url.dll,FileProtocolHandler".to_string(),
        url.to_string(),
    ];
    #[cfg(all(unix, not(target_os = "macos")))]
    return vec!["xdg-open".to_string(), url.to_string()];
    #[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
    vec!["open".to_string(), url.to_string()]
}

#[cfg(test)]
mod security_tests {
    use super::*;

    #[test]
    fn url_actions() {
        use UrlAction::*;
        assert_eq!(url_action("https://a.b/c"), Open("https://a.b/c".into()));
        assert_eq!(url_action("HTTP://a.b"), Open("HTTP://a.b".into()));
        assert_eq!(url_action("mailto:me@x.y"), Open("mailto:me@x.y".into()));
        assert_eq!(
            url_action("www.rust-lang.org"),
            Open("https://www.rust-lang.org".into())
        );
        assert_eq!(
            url_action("file://host/tmp/x.txt"),
            File("/tmp/x.txt".into())
        );
        assert_eq!(url_action("file:///tmp/x"), File("/tmp/x".into()));
        assert_eq!(
            url_action("example.com:443"),
            Open("http://example.com:443".into())
        );
        assert_eq!(
            url_action("localhost:8080/api"),
            Open("http://localhost:8080/api".into())
        );
        assert_eq!(url_action("a.b:99999"), Copy("a.b:99999".into()));
        for bad in [
            "javascript:alert(1)",
            "x-apple.systempreferences:com.apple.preference.security",
            "smb://evil/share",
            "ssh://h",
            "ftp://h/x",
            "vscode://file/etc/passwd",
            "-a Calculator",
            "https:",
            "https://",
            "https://a.b/\nx\x1b",
            "mailto:",
            "file:relative",
            "data:text/html,x",
        ] {
            assert!(matches!(url_action(bad), Copy(_)), "{bad}");
        }
        assert!(matches!(url_action("https://a b"), Copy(_)));
        assert!(matches!(url_action("https://a.b/\u{7}"), Copy(_)));
    }

    #[test]
    fn code_launching_files() {
        for p in [
            "/Applications/Calculator.app",
            "/Applications/Calculator.app/",
            "/tmp/run.command",
            "/tmp/x.PY",
            "/tmp/i.pkg",
            "/tmp/a.webloc",
            "/tmp/s.scpt",
            "/tmp/x.sh",
        ] {
            assert!(launches_code(p, false), "{p}");
        }
        for p in [
            "/tmp/a.txt",
            "/tmp/main.rs",
            "/tmp/README",
            "/tmp/dir.d/file",
            "/tmp/a.png",
        ] {
            assert!(!launches_code(p, false), "{p}");
        }
        assert!(launches_code("/tmp/plain", true));
        assert_eq!(not_an_option("-a"), "./-a");
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            system_open_argv("/A.app", true, true),
            v(&["open", "-R", "/A.app"])
        );
        assert_eq!(
            system_open_argv("/x.command", false, false),
            v(&["open", "-t", "/x.command"])
        );
        assert_eq!(
            system_open_argv("/bin/tool", false, true),
            v(&["open", "-t", "/bin/tool"])
        );
        assert_eq!(
            system_open_argv("/a.txt", false, false),
            v(&["open", "/a.txt"])
        );
        assert_eq!(system_open_argv("/dir", true, true), v(&["open", "/dir"]));
        assert_eq!(
            system_open_argv("-x.txt", false, false),
            v(&["open", "./-x.txt"])
        );
        assert_eq!(not_an_option("/x"), "/x");
    }

    #[test]
    fn quoting_blocks_zsh_equals_expansion() {
        assert_eq!(shell_quote("=ls"), "'=ls'");
        assert_eq!(shell_quote("/a=b"), "/a=b");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_handler_gui_editors_and_args() {
        assert_eq!(
            default_handler(Some("code --wait"), None),
            "code --wait -g {file}:{line}:{col}"
        );
        assert_eq!(
            default_handler(Some("code-insiders"), None),
            "code-insiders -g {file}:{line}:{col}"
        );
        assert_eq!(
            default_handler(Some("cursor"), None),
            "cursor -g {file}:{line}:{col}"
        );
        assert_eq!(
            default_handler(Some("windsurf"), None),
            "windsurf -g {file}:{line}:{col}"
        );
        assert_eq!(
            default_handler(Some("/usr/local/bin/zed"), None),
            "/usr/local/bin/zed {file}:{line}:{col}"
        );
        assert_eq!(
            default_handler(Some("subl"), None),
            "subl {file}:{line}:{col}"
        );
        assert_eq!(
            default_handler(Some("sublime_text --wait"), None),
            "sublime_text --wait {file}:{line}:{col}"
        );
        assert_eq!(default_handler(Some("mate"), None), "mate -l {line} {file}");
        for jb in [
            "idea",
            "goland",
            "rustrover",
            "pycharm",
            "webstorm",
            "clion",
        ] {
            assert_eq!(
                default_handler(Some(jb), None),
                format!("{jb} --line {{line}} {{file}}")
            );
        }
        assert_eq!(
            default_handler(Some("nova"), None),
            "nova open {file} -l {line}"
        );
    }

    #[test]
    fn default_handler_terminal_editors_and_precedence() {
        for term_ed in [
            "vim", "nvim", "nano", "emacs", "hx", "helix", "micro", "kak", "",
        ] {
            assert_eq!(default_handler(Some(term_ed), None), "open {file}");
        }
        assert_eq!(default_handler(None, None), "open {file}");
        assert_eq!(
            default_handler(Some("vim"), Some("code")),
            "code -g {file}:{line}:{col}"
        );
        assert_eq!(
            default_handler(Some("zed"), Some("code")),
            "zed {file}:{line}:{col}"
        );
    }

    #[test]
    fn expand_basic_and_defaults() {
        assert_eq!(
            expand(
                "code -g {file}:{line}:{col}",
                "src/main.rs",
                Some(42),
                Some(9)
            ),
            Some(vec!["code".into(), "-g".into(), "src/main.rs:42:9".into(),])
        );
        assert_eq!(
            expand("code -g {file}:{line}:{col}", "a.rs", None, None),
            Some(vec!["code".into(), "-g".into(), "a.rs:1:1".into()])
        );
        assert_eq!(expand("", "a.rs", None, None), None);
        assert_eq!(expand("   \t  ", "a.rs", None, None), None);
    }

    #[test]
    fn expand_quotes_escapes_and_injection_safety() {
        // Path with spaces and quotes stays one argv element.
        assert_eq!(
            expand(
                r#"'my editor' "--flag=a b" \"quoted\" {file}"#,
                r#"dir/it's "a" file.rs"#,
                Some(3),
                Some(4),
            ),
            Some(vec![
                "my editor".into(),
                "--flag=a b".into(),
                "\"quoted\"".into(),
                r#"dir/it's "a" file.rs"#.into(),
            ])
        );
        // Shell injection attempt stays inside a single argv element.
        assert_eq!(
            expand("open {file}", "x; rm -rf ~", None, None),
            Some(vec!["open".into(), "x; rm -rf ~".into()])
        );
        // Placeholder-like text inside filename is not re-expanded.
        assert_eq!(
            expand("open {file}:{line}:{col}", "{line}.rs", Some(9), Some(2)),
            Some(vec!["open".into(), "{line}.rs:9:2".into()])
        );
        // Unknown braces stay literal.
        assert_eq!(
            expand("cmd {other} {file}", "a.rs", None, None),
            Some(vec!["cmd".into(), "{other}".into(), "a.rs".into()])
        );
        // Backslash escapes inside double quotes.
        assert_eq!(
            expand(r#"cmd "a\"b\\c\nd" {file}"#, "f", None, None),
            Some(vec!["cmd".into(), r#"a"b\c\nd"#.into(), "f".into()])
        );
    }

    #[test]
    fn resolve_paths_lexically() {
        assert_eq!(resolve("/a/b/../c/./d", "/cwd", "/home/u"), "/a/c/d");
        assert_eq!(resolve("/../../a", "/cwd", "/home/u"), "/a");
        assert_eq!(resolve("/", "/cwd", "/home/u"), "/");
        assert_eq!(
            resolve("~/docs/../code/a.rs", "/cwd", "/home/u"),
            "/home/u/code/a.rs"
        );
        assert_eq!(resolve("~", "/cwd", "/home/u/"), "/home/u");
        assert_eq!(
            resolve("../other/file.rs", "/repo/sub", "/home/u"),
            "/repo/other/file.rs"
        );
        assert_eq!(
            resolve("src/./main.rs", "/repo", "/home/u"),
            "/repo/src/main.rs"
        );
        assert_eq!(resolve("../../a", "sub", "/home/u"), "../a");
        assert_eq!(resolve(".", "", "/home/u"), ".");
        assert_eq!(resolve("~/a", "/cwd", ""), "~/a");
    }

    #[test]
    fn split_location_all_forms() {
        assert_eq!(
            split_location("src/main.rs:42:9"),
            ("src/main.rs", Some(42), Some(9))
        );
        assert_eq!(split_location("a.rs:7"), ("a.rs", Some(7), None));
        assert_eq!(split_location("a.rs(12,5)"), ("a.rs", Some(12), Some(5)));
        assert_eq!(split_location("a.rs(12, 5)"), ("a.rs", Some(12), Some(5)));
        assert_eq!(split_location("a.rs(12)"), ("a.rs", Some(12), None));
        assert_eq!(split_location("a.rs"), ("a.rs", None, None));
        assert_eq!(split_location("http://x:80"), ("http://x:80", None, None));
        assert_eq!(
            split_location("https://example.com:443/a:1"),
            ("https://example.com:443/a:1", None, None)
        );
        assert_eq!(
            split_location("mailto:user@example.com"),
            ("mailto:user@example.com", None, None)
        );
        assert_eq!(split_location("C:\\x"), ("C:\\x", None, None));
        assert_eq!(
            split_location("C:\\dir\\a.rs:7"),
            ("C:\\dir\\a.rs", Some(7), None)
        );
        assert_eq!(split_location(":42"), (":42", None, None));
        assert_eq!(split_location("a.rs:notanum"), ("a.rs:notanum", None, None));
        assert_eq!(split_location("a.rs(+5)"), ("a.rs(+5)", None, None));
        assert_eq!(
            split_location("a.rs:999999999999999999"),
            ("a.rs:999999999999999999", None, None)
        );
    }

    #[test]
    fn is_url_schemes() {
        assert!(is_url("http://example.com"));
        assert!(is_url("HTTPS://example.com/path?a=1"));
        assert!(is_url("file:///tmp/a.txt"));
        assert!(is_url("mailto:user@example.com"));
        assert!(is_url("ssh://user@host:22"));
        assert!(is_url("ftp://ftp.example.com/file"));

        assert!(!is_url("http:80"));
        assert!(!is_url("file:42"));
        assert!(!is_url("mailto:"));
        assert!(!is_url("ws://example.com"));
        assert!(!is_url("/abs/path"));
        assert!(!is_url("src/main.rs:10:2"));
    }

    #[test]
    fn shell_quote_cases() {
        assert_eq!(shell_quote("src/main.rs"), "src/main.rs");
        assert_eq!(shell_quote("A-Z_0.9:@%+=,-/"), "A-Z_0.9:@%+=,-/");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("hello world"), "'hello world'");
        assert_eq!(shell_quote("it's here"), "'it'\\''s here'");
        assert_eq!(shell_quote("x; rm -rf ~"), "'x; rm -rf ~'");
        assert_eq!(shell_quote("'"), "''\\'''");
    }

    #[test]
    fn editors_from_both_former_lists() {
        assert_eq!(
            default_handler(Some("codium"), None),
            "codium -g {file}:{line}:{col}"
        );
        assert_eq!(
            default_handler(Some("zeditor"), None),
            "zeditor {file}:{line}:{col}"
        );
        assert_eq!(
            default_handler(Some("bbedit"), None),
            "bbedit +{line} {file}"
        );
        assert_eq!(
            default_handler(Some("fleet"), None),
            "fleet --line {line} {file}"
        );
    }

    #[test]
    fn one_policy_for_files() {
        // Blank settings fall back to the environment.
        assert_eq!(
            handler_template(Some("  "), None, Some("zed")),
            "zed {file}:{line}:{col}"
        );
        assert_eq!(
            handler_template(Some("hx {file}"), Some("code"), None),
            "hx {file}"
        );
        assert_eq!(handler_template(None, None, None), "open {file}");
        // The system opener never runs code, whatever the caller.
        assert_eq!(
            file_argv("open {file}", "/tmp/x.command", Some(3), None, false, false),
            Some(vec!["open".into(), "-t".into(), "/tmp/x.command".into()])
        );
        assert_eq!(
            file_argv(" open {file} ", "/A.app", None, None, true, false),
            Some(vec!["open".into(), "-R".into(), "/A.app".into()])
        );
        assert_eq!(
            file_argv("open {file}", "/tmp/notes.txt", None, None, false, false),
            Some(vec!["open".into(), "/tmp/notes.txt".into()])
        );
        // Editor templates: the path is one literal, option-safe word.
        assert_eq!(
            file_argv(
                "code -g {file}:{line}",
                "-rf x",
                Some(2),
                None,
                false,
                false
            ),
            Some(vec!["code".into(), "-g".into(), "./-rf x:2".into()])
        );
        assert_eq!(file_argv("", "/x", None, None, false, false), None);
    }

    #[test]
    fn file_kinds() {
        let dir = std::env::temp_dir().join(format!("lb-open-kind-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("run.txt");
        std::fs::write(&f, "x").unwrap();
        let fs = f.to_string_lossy().into_owned();
        assert_eq!(file_kind(&dir.to_string_lossy()), (true, false));
        assert_eq!(file_kind(&fs), (false, false));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(file_kind(&fs), (false, true));
        }
        assert_eq!(file_kind("/no/such/file/here"), (false, false));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn url_opener() {
        let v = url_opener_argv("https://x.y");
        assert_eq!(v.last().map(String::as_str), Some("https://x.y"));
        #[cfg(target_os = "macos")]
        assert_eq!(v, ["open", "https://x.y"]);
        #[cfg(all(unix, not(target_os = "macos")))]
        assert_eq!(v, ["xdg-open", "https://x.y"]);
    }
}
