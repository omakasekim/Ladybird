//! A tiny syntax lexer for diff colouring: keywords, strings, comments, numbers. One line at a
//! time with a little carried state (block comments, triple-quoted strings), so a hunk that
//! starts inside a comment can be off until the comment ends. That is the trade for staying
//! small: no grammar files, no regex, a few KB of code instead of syntect's megabytes.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tok {
    Plain,
    Keyword,
    String,
    Comment,
    Number,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Rust,
    /// C, C++, Objective-C, Java, Kotlin, Swift, C#, Go, Zig, Dart, Scala.
    CLike,
    /// JavaScript, TypeScript.
    Js,
    Python,
    /// sh, bash, zsh, fish.
    Shell,
    /// TOML, YAML, INI, Dockerfile, Makefile, conf: `#` comments and strings.
    Conf,
    Json,
    Lua,
    Sql,
    Ruby,
}

/// Carried between lines of one hunk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Normal,
    /// Inside `/* */` (or Lua `--[[ ]]`).
    Block,
    /// Inside a Python `"""` / `'''` string (the quote byte).
    Triple(u8),
}

pub fn lang_for(path: &str) -> Option<Lang> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "makefile" | "dockerfile" | "containerfile" | ".gitignore" | ".env" | "cmakelists.txt" => {
            return Some(Lang::Conf);
        }
        "gemfile" | "rakefile" => return Some(Lang::Ruby),
        _ => {}
    }
    let ext = lower.rsplit_once('.').map(|(_, e)| e)?;
    Some(match ext {
        "rs" => Lang::Rust,
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "m" | "mm" | "java" | "kt" | "kts"
        | "swift" | "cs" | "go" | "zig" | "dart" | "scala" | "glsl" | "wgsl" | "metal"
        | "proto" => Lang::CLike,
        "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx" | "mts" => Lang::Js,
        "py" | "pyi" => Lang::Python,
        "sh" | "bash" | "zsh" | "fish" | "ksh" => Lang::Shell,
        "toml" | "yaml" | "yml" | "ini" | "cfg" | "conf" | "mk" | "cmake" | "nix" | "tf" => {
            Lang::Conf
        }
        "json" | "jsonc" | "json5" => Lang::Json,
        "lua" => Lang::Lua,
        "sql" => Lang::Sql,
        "rb" => Lang::Ruby,
        _ => return None,
    })
}

const RUST: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type",
    "unsafe", "use", "where", "while", "Some", "None", "Ok", "Err",
];
const CLIKE: &[&str] = &[
    "auto",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "default",
    "defer",
    "delete",
    "do",
    "else",
    "enum",
    "extern",
    "false",
    "final",
    "for",
    "func",
    "fun",
    "go",
    "goto",
    "if",
    "import",
    "interface",
    "let",
    "namespace",
    "new",
    "nil",
    "null",
    "nullptr",
    "override",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "self",
    "sizeof",
    "static",
    "struct",
    "switch",
    "template",
    "this",
    "throw",
    "true",
    "try",
    "typedef",
    "union",
    "var",
    "val",
    "virtual",
    "void",
    "volatile",
    "while",
    "chan",
    "range",
    "select",
    "map",
    "type",
    "guard",
];
const JS: &[&str] = &[
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "default",
    "delete",
    "do",
    "else",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "from",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "interface",
    "let",
    "new",
    "null",
    "of",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "type",
    "typeof",
    "undefined",
    "var",
    "void",
    "while",
    "yield",
];
const PYTHON: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
    "else", "except", "False", "finally", "for", "from", "global", "if", "import", "in", "is",
    "lambda", "None", "nonlocal", "not", "or", "pass", "raise", "return", "self", "True", "try",
    "while", "with", "yield",
];
const SHELL: &[&str] = &[
    "case", "do", "done", "elif", "else", "esac", "export", "fi", "for", "function", "if", "in",
    "local", "readonly", "return", "set", "then", "until", "while", "end",
];
const CONF: &[&str] = &["true", "false", "yes", "no", "null", "on", "off"];
const LUA: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local",
    "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];
const SQL: &[&str] = &[
    "select", "from", "where", "insert", "into", "values", "update", "set", "delete", "create",
    "table", "index", "drop", "alter", "and", "or", "not", "null", "join", "on", "as", "order",
    "by", "group", "limit", "primary", "key", "begin", "commit",
];
const RUBY: &[&str] = &[
    "begin", "class", "def", "do", "else", "elsif", "end", "ensure", "false", "if", "module",
    "nil", "require", "rescue", "return", "self", "then", "true", "unless", "until", "when",
    "while", "yield",
];

struct Rules {
    line: &'static [&'static str],
    block: Option<(&'static str, &'static str)>,
    keywords: &'static [&'static str],
    /// `'` starts a string (else it is a char/lifetime or plain text).
    single_quote: bool,
    backtick: bool,
    triple: bool,
    case_insensitive: bool,
}

fn rules(l: Lang) -> Rules {
    let base = Rules {
        line: &["//"],
        block: Some(("/*", "*/")),
        keywords: CLIKE,
        single_quote: true,
        backtick: false,
        triple: false,
        case_insensitive: false,
    };
    match l {
        Lang::Rust => Rules {
            keywords: RUST,
            // 'a lifetimes: only treat 'x' (closed within 3 chars) as a char below.
            single_quote: false,
            ..base
        },
        Lang::CLike => base,
        Lang::Js => Rules {
            keywords: JS,
            backtick: true,
            ..base
        },
        Lang::Python => Rules {
            line: &["#"],
            block: None,
            keywords: PYTHON,
            triple: true,
            ..base
        },
        Lang::Shell => Rules {
            line: &["#"],
            block: None,
            keywords: SHELL,
            ..base
        },
        Lang::Conf => Rules {
            line: &["#", ";"],
            block: None,
            keywords: CONF,
            ..base
        },
        Lang::Json => Rules {
            keywords: CONF,
            single_quote: false,
            ..base
        },
        Lang::Lua => Rules {
            line: &["--"],
            block: Some(("--[[", "]]")),
            keywords: LUA,
            ..base
        },
        Lang::Sql => Rules {
            line: &["--"],
            keywords: SQL,
            case_insensitive: true,
            ..base
        },
        Lang::Ruby => Rules {
            line: &["#"],
            block: None,
            keywords: RUBY,
            ..base
        },
    }
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Splits `line` into coloured spans (byte ranges, in order, covering the whole line).
pub fn spans(lang: Lang, line: &str, st: &mut State) -> Vec<(usize, usize, Tok)> {
    let r = rules(lang);
    let b = line.as_bytes();
    let mut out: Vec<(usize, usize, Tok)> = Vec::new();
    let mut push = |s: usize, e: usize, t: Tok| {
        if e <= s {
            return;
        }
        if let Some(last) = out.last_mut()
            && last.2 == t
            && last.1 == s
        {
            last.1 = e;
            return;
        }
        out.push((s, e, t));
    };
    let mut i = 0;
    let mut plain = 0;
    // Continue a block comment or triple string from the previous line.
    match *st {
        State::Block => {
            let end = r.block.map_or("*/", |b| b.1);
            match line.find(end) {
                Some(p) => {
                    i = p + end.len();
                    push(0, i, Tok::Comment);
                    *st = State::Normal;
                }
                None => {
                    push(0, b.len(), Tok::Comment);
                    return out;
                }
            }
            plain = i;
        }
        State::Triple(q) => {
            let pat = [q, q, q];
            match line.as_bytes().windows(3).position(|w| w == pat) {
                Some(p) => {
                    i = p + 3;
                    push(0, i, Tok::String);
                    *st = State::Normal;
                }
                None => {
                    push(0, b.len(), Tok::String);
                    return out;
                }
            }
            plain = i;
        }
        State::Normal => {}
    }
    while i < b.len() {
        let rest = &line[i..];
        let c = b[i];
        // Comments.
        if let Some((open, _)) = r.block
            && rest.starts_with(open)
        {
            push(plain, i, Tok::Plain);
            let close = r.block.map_or("*/", |b| b.1);
            match rest[open.len()..].find(close) {
                Some(p) => {
                    let e = i + open.len() + p + close.len();
                    push(i, e, Tok::Comment);
                    i = e;
                }
                None => {
                    push(i, b.len(), Tok::Comment);
                    *st = State::Block;
                    return out;
                }
            }
            plain = i;
            continue;
        }
        if r.line.iter().any(|m| rest.starts_with(m)) {
            // Shell `$#` / `${#x}` are not comments.
            let shell_var = matches!(lang, Lang::Shell | Lang::Conf)
                && i > 0
                && matches!(b[i - 1], b'$' | b'{');
            if !shell_var {
                push(plain, i, Tok::Plain);
                push(i, b.len(), Tok::Comment);
                return out;
            }
        }
        // Strings.
        if r.triple && (rest.starts_with("\"\"\"") || rest.starts_with("'''")) {
            push(plain, i, Tok::Plain);
            let q = c;
            let pat = [q, q, q];
            match b[i + 3..].windows(3).position(|w| w == pat) {
                Some(p) => {
                    let e = i + 3 + p + 3;
                    push(i, e, Tok::String);
                    i = e;
                }
                None => {
                    push(i, b.len(), Tok::String);
                    *st = State::Triple(q);
                    return out;
                }
            }
            plain = i;
            continue;
        }
        let quote = c == b'"'
            || (c == b'\'' && r.single_quote)
            || (c == b'`' && r.backtick)
            || (c == b'\'' && lang == Lang::Rust && is_rust_char(&b[i..]));
        if quote {
            push(plain, i, Tok::Plain);
            let mut j = i + 1;
            while j < b.len() {
                if b[j] == b'\\' {
                    j += 2;
                    continue;
                }
                if b[j] == c {
                    j += 1;
                    break;
                }
                j += 1;
            }
            let mut e = j.min(b.len());
            while !line.is_char_boundary(e) {
                e += 1;
            }
            push(i, e, Tok::String);
            i = e;
            plain = i;
            continue;
        }
        // Numbers (not inside identifiers).
        if c.is_ascii_digit() && (i == 0 || !is_ident_byte_before(line, i)) {
            push(plain, i, Tok::Plain);
            let mut j = i + 1;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_' || b[j] == b'.') {
                j += 1;
            }
            push(i, j, Tok::Number);
            i = j;
            plain = i;
            continue;
        }
        // Identifiers / keywords.
        let ch = rest.chars().next().unwrap_or(' ');
        if is_ident(ch) {
            let mut j = i;
            for (o, cc) in rest.char_indices() {
                if !is_ident(cc) {
                    break;
                }
                j = i + o + cc.len_utf8();
            }
            let word = &line[i..j];
            let kw = if r.case_insensitive {
                r.keywords.iter().any(|k| k.eq_ignore_ascii_case(word))
            } else {
                r.keywords.contains(&word)
            };
            if kw {
                push(plain, i, Tok::Plain);
                push(i, j, Tok::Keyword);
                plain = j;
            }
            i = j;
            continue;
        }
        i += ch.len_utf8();
    }
    push(plain, b.len(), Tok::Plain);
    out
}

fn is_ident_byte_before(line: &str, i: usize) -> bool {
    line[..i].chars().next_back().is_some_and(is_ident)
}

/// `'x'`, `'\n'`, `'\u{..}'`: a char literal, not a lifetime.
fn is_rust_char(b: &[u8]) -> bool {
    if b.len() >= 3 && b[1] != b'\\' && b[2] == b'\'' {
        return true;
    }
    if b.len() >= 4 && b[1] == b'\\' {
        return b[2..].iter().take(10).any(|&c| c == b'\'');
    }
    // A multibyte char: 'é'.
    if b.len() >= 3 && b[1] >= 0x80 {
        let s = std::str::from_utf8(&b[1..b.len().min(6)]).unwrap_or("");
        let mut it = s.chars();
        if let Some(c) = it.next() {
            return b.get(1 + c.len_utf8()) == Some(&b'\'');
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(lang: Lang, line: &str) -> Vec<(String, Tok)> {
        let mut st = State::Normal;
        spans(lang, line, &mut st)
            .into_iter()
            .map(|(s, e, t)| (line[s..e].to_string(), t))
            .collect()
    }

    fn of(v: &[(String, Tok)], t: Tok) -> Vec<&str> {
        v.iter()
            .filter(|(_, k)| *k == t)
            .map(|(s, _)| s.as_str())
            .collect()
    }

    #[test]
    fn languages_by_path() {
        assert_eq!(lang_for("src/main.rs"), Some(Lang::Rust));
        assert_eq!(lang_for("a/b/App.TSX"), Some(Lang::Js));
        assert_eq!(lang_for("Makefile"), Some(Lang::Conf));
        assert_eq!(lang_for("x.py"), Some(Lang::Python));
        assert_eq!(lang_for("문서/스크립트.sh"), Some(Lang::Shell));
        assert_eq!(lang_for("README"), None);
        assert_eq!(lang_for("image.png"), None);
    }

    #[test]
    fn rust_line() {
        let v = toks(
            Lang::Rust,
            "pub fn f<'a>(x: &'a str) -> u32 { let c = 'x'; 42 } // done",
        );
        assert_eq!(of(&v, Tok::Keyword), ["pub", "fn", "let"]);
        assert_eq!(of(&v, Tok::String), ["'x'"]);
        assert_eq!(of(&v, Tok::Number), ["42"]);
        assert_eq!(of(&v, Tok::Comment), ["// done"]);
        // Spans cover the line exactly, in order.
        let joined: String = v.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(
            joined,
            "pub fn f<'a>(x: &'a str) -> u32 { let c = 'x'; 42 } // done"
        );
    }

    #[test]
    fn strings_with_escapes_and_korean() {
        let v = toks(Lang::Js, r#"const s = "a \"q\" 한글"; let t = `x`;"#);
        assert_eq!(of(&v, Tok::String), [r#""a \"q\" 한글""#, "`x`"]);
        let v = toks(Lang::Rust, "let 이름 = \"값\";");
        assert_eq!(of(&v, Tok::String), ["\"값\""]);
    }

    #[test]
    fn block_comments_carry_over_lines() {
        let mut st = State::Normal;
        let a = spans(Lang::CLike, "int x; /* start", &mut st);
        assert_eq!(st, State::Block);
        assert_eq!(a.last().unwrap().2, Tok::Comment);
        let b = spans(Lang::CLike, "still comment", &mut st);
        assert_eq!(b, vec![(0, 13, Tok::Comment)]);
        let c = spans(Lang::CLike, "end */ return 1;", &mut st);
        assert_eq!(st, State::Normal);
        assert_eq!(c[0], (0, 6, Tok::Comment));
        assert!(c.iter().any(|s| s.2 == Tok::Keyword));
    }

    #[test]
    fn python_triple_quotes_and_hash_comments() {
        let mut st = State::Normal;
        let _ = spans(Lang::Python, "def f():  \"\"\"doc", &mut st);
        assert_eq!(st, State::Triple(b'"'));
        let s = spans(Lang::Python, "end\"\"\" # c", &mut st);
        assert_eq!(st, State::Normal);
        assert_eq!(s[0].2, Tok::String);
        assert_eq!(s.last().unwrap().2, Tok::Comment);
    }

    #[test]
    fn shell_dollar_hash_is_not_a_comment() {
        let v = toks(Lang::Shell, "if [ $# -gt 0 ]; then echo ${#x}; fi # real");
        assert_eq!(of(&v, Tok::Comment), ["# real"]);
        assert_eq!(of(&v, Tok::Keyword), ["if", "then", "fi"]);
    }

    #[test]
    fn numbers_inside_identifiers_are_plain() {
        let v = toks(Lang::CLike, "int x2 = 0x1F + 3.5;");
        assert_eq!(of(&v, Tok::Number), ["0x1F", "3.5"]);
    }

    #[test]
    fn unterminated_and_odd_input_never_panics() {
        for lang in [
            Lang::Rust,
            Lang::CLike,
            Lang::Js,
            Lang::Python,
            Lang::Shell,
            Lang::Conf,
            Lang::Json,
            Lang::Lua,
            Lang::Sql,
            Lang::Ruby,
        ] {
            for line in [
                "\"open",
                "'",
                "'\\",
                "/*",
                "--[[",
                "\"\"\"",
                "é'",
                "'é",
                "\u{fffd}\t한",
                "",
                "\\",
                "\"\\한",
            ] {
                let mut st = State::Normal;
                let s = spans(lang, line, &mut st);
                let mut at = 0;
                for (a, b, _) in &s {
                    assert_eq!(*a, at, "{lang:?} {line:?} {s:?}");
                    assert!(line.is_char_boundary(*b));
                    at = *b;
                }
                assert_eq!(at, line.len(), "{lang:?} {line:?}");
                let _ = spans(lang, line, &mut st);
            }
        }
    }

    #[test]
    fn sql_is_case_insensitive() {
        let v = toks(Lang::Sql, "SELECT id FROM t -- note");
        assert_eq!(of(&v, Tok::Keyword), ["SELECT", "FROM"]);
        assert_eq!(of(&v, Tok::Comment), ["-- note"]);
    }
}
