//! A small syntax lexer for diff colouring. One line at a time with a little carried state
//! (block comments, multi-line strings, Markdown fences), so a hunk that starts inside a
//! comment can be off until the comment ends. That is the trade for staying small: tables and
//! one scanner, no grammar files and no regex.
//!
//! What it finds: keywords, types (capitalized names and built-in ones), calls, strings,
//! comments, numbers and constants, attributes (decorators, preprocessor lines, shell
//! variables) and keys (JSON, YAML, TOML, CSS properties, Make targets).

#[rustfmt::skip] // word tables, packed
mod words;

use words::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tok {
    Plain,
    Keyword,
    Type,
    /// A name being called or a macro.
    Func,
    String,
    Comment,
    Number,
    /// `#[derive]`, `@decorator`, `#include`, `$VAR`.
    Attr,
    /// The name side of a key/value pair.
    Key,
}

/// One coloured byte range of a line.
pub type Span = (usize, usize, Tok);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Rust,
    /// C, C++, Objective-C and shader languages.
    C,
    CSharp,
    Go,
    Java,
    Kotlin,
    Swift,
    Scala,
    Dart,
    Zig,
    Proto,
    /// JavaScript, TypeScript.
    Js,
    /// Vue, Svelte, Astro: markup lines, everything else as script.
    Component,
    Python,
    Ruby,
    Php,
    Lua,
    Elixir,
    /// sh, bash, zsh, fish.
    Shell,
    PowerShell,
    Docker,
    Make,
    Sql,
    GraphQl,
    Hcl,
    Nix,
    Json,
    Toml,
    Yaml,
    /// INI, `.env`, `.gitignore` and other `#` files.
    Conf,
    Css,
    Html,
    Markdown,
}

#[cfg(test)]
pub const ALL: &[Lang] = &[
    Lang::Rust,
    Lang::C,
    Lang::CSharp,
    Lang::Go,
    Lang::Java,
    Lang::Kotlin,
    Lang::Swift,
    Lang::Scala,
    Lang::Dart,
    Lang::Zig,
    Lang::Proto,
    Lang::Js,
    Lang::Component,
    Lang::Python,
    Lang::Ruby,
    Lang::Php,
    Lang::Lua,
    Lang::Elixir,
    Lang::Shell,
    Lang::PowerShell,
    Lang::Docker,
    Lang::Make,
    Lang::Sql,
    Lang::GraphQl,
    Lang::Hcl,
    Lang::Nix,
    Lang::Json,
    Lang::Toml,
    Lang::Yaml,
    Lang::Conf,
    Lang::Css,
    Lang::Html,
    Lang::Markdown,
];

/// What ends a string that runs over lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Close {
    /// Three of this quote.
    Triple(u8),
    /// One of this quote (JS templates, Go raw strings, Rust strings).
    Quote(u8),
    /// `"` and this many `#` (Rust raw strings).
    Hash(u8),
}

/// Carried between lines of one hunk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Normal,
    /// Inside a block comment, this many levels deep.
    Block(u8),
    Str(Close),
    /// Inside a Markdown code fence: its character and length.
    Fence(u8, u8),
    /// Inside an HTML tag that did not end on its line.
    Tag,
}

/// The language of a file by its name.
pub fn lang_for(path: &str) -> Option<Lang> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "makefile" | "gnumakefile" | "justfile" => return Some(Lang::Make),
        "dockerfile" | "containerfile" => return Some(Lang::Docker),
        ".gitignore" | ".dockerignore" | ".gitattributes" | ".env" | ".editorconfig"
        | "codeowners" | "cmakelists.txt" => return Some(Lang::Conf),
        "gemfile" | "rakefile" | "podfile" => return Some(Lang::Ruby),
        "cargo.lock" | "poetry.lock" | "uv.lock" => return Some(Lang::Toml),
        "flake.lock" | "composer.lock" => return Some(Lang::Json),
        ".bashrc" | ".zshrc" | ".profile" | ".bash_profile" | ".zprofile" => {
            return Some(Lang::Shell);
        }
        "go.mod" | "go.work" => return Some(Lang::Go),
        _ => {}
    }
    if lower.starts_with("dockerfile.") {
        return Some(Lang::Docker);
    }
    if lower.starts_with(".env.") {
        return Some(Lang::Conf);
    }
    let ext = lower.rsplit_once('.').map(|(_, e)| e)?;
    Some(match ext {
        "rs" => Lang::Rust,
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "m" | "mm" | "glsl" | "vert"
        | "frag" | "hlsl" | "wgsl" | "metal" | "cu" | "ino" => Lang::C,
        "cs" => Lang::CSharp,
        "go" => Lang::Go,
        "java" | "groovy" | "gradle" => Lang::Java,
        "kt" | "kts" => Lang::Kotlin,
        "swift" => Lang::Swift,
        "scala" | "sbt" | "sc" => Lang::Scala,
        "dart" => Lang::Dart,
        "zig" | "zon" => Lang::Zig,
        "proto" => Lang::Proto,
        "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx" | "mts" | "cts" => Lang::Js,
        "vue" | "svelte" | "astro" => Lang::Component,
        "py" | "pyi" | "pyx" | "bzl" | "star" => Lang::Python,
        "rb" | "rake" | "gemspec" => Lang::Ruby,
        "php" => Lang::Php,
        "lua" | "luau" => Lang::Lua,
        "ex" | "exs" => Lang::Elixir,
        "sh" | "bash" | "zsh" | "fish" | "ksh" => Lang::Shell,
        "ps1" | "psm1" => Lang::PowerShell,
        "mk" => Lang::Make,
        "sql" => Lang::Sql,
        "graphql" | "gql" => Lang::GraphQl,
        "tf" | "tfvars" | "hcl" => Lang::Hcl,
        "nix" => Lang::Nix,
        "json" | "jsonc" | "json5" | "webmanifest" => Lang::Json,
        "toml" => Lang::Toml,
        "yaml" | "yml" => Lang::Yaml,
        "ini" | "cfg" | "conf" | "cmake" | "properties" | "service" => Lang::Conf,
        "css" | "scss" | "less" => Lang::Css,
        "html" | "htm" | "xml" | "svg" | "plist" | "xhtml" | "xaml" => Lang::Html,
        "md" | "markdown" | "mdx" => Lang::Markdown,
        _ => return None,
    })
}

/// What `'` starts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Single {
    Str,
    /// A char literal when it closes at once, else a Rust lifetime.
    Char,
    No,
}

struct Rules {
    line: &'static [&'static str],
    block: Option<(&'static str, &'static str)>,
    /// Block comments nest.
    nested: bool,
    keywords: &'static [&'static str],
    /// Built-in type names; capitalized names are types too when `caps`.
    types: &'static [&'static str],
    caps: bool,
    /// `name(` is a call.
    calls: bool,
    single: Single,
    /// A backtick string, which may run over lines.
    backtick: bool,
    /// `"""` / `'''` strings, which may run over lines.
    triple: bool,
    /// `"` strings may run over lines.
    multiline: bool,
    /// `@name` is an attribute.
    at: bool,
    /// `$name` is a variable.
    dollar: bool,
    /// `/x/` can be a regular expression.
    regex: bool,
    /// `name:` or `name =` opening a line is a key.
    keys: bool,
    ignore_case: bool,
}

const BASE: Rules = Rules {
    line: &["//"],
    block: Some(("/*", "*/")),
    nested: false,
    keywords: &[],
    types: &[],
    caps: true,
    calls: true,
    single: Single::Str,
    backtick: false,
    triple: false,
    multiline: false,
    at: false,
    dollar: false,
    regex: false,
    keys: false,
    ignore_case: false,
};

/// `#` comments, no blocks: scripts and configuration.
const HASH: Rules = Rules {
    line: &["#"],
    block: None,
    ..BASE
};

/// Configuration: keys and values, no code.
const DATA: Rules = Rules {
    caps: false,
    calls: false,
    keys: true,
    keywords: CONSTANTS,
    ..HASH
};

static RUST_RULES: Rules = Rules {
    nested: true,
    keywords: RUST,
    types: RUST_TYPES,
    single: Single::Char,
    multiline: true,
    ..BASE
};
static C_RULES: Rules = Rules {
    keywords: C,
    types: C_TYPES,
    ..BASE
};
static CSHARP_RULES: Rules = Rules {
    keywords: CSHARP,
    types: CSHARP_TYPES,
    triple: true,
    ..BASE
};
static GO_RULES: Rules = Rules {
    keywords: GO,
    types: GO_TYPES,
    backtick: true,
    ..BASE
};
static JAVA_RULES: Rules = Rules {
    keywords: JAVA,
    types: JAVA_TYPES,
    triple: true,
    at: true,
    ..BASE
};
static KOTLIN_RULES: Rules = Rules {
    nested: true,
    keywords: KOTLIN,
    triple: true,
    at: true,
    ..BASE
};
static SWIFT_RULES: Rules = Rules {
    nested: true,
    keywords: SWIFT,
    single: Single::No,
    triple: true,
    at: true,
    ..BASE
};
static SCALA_RULES: Rules = Rules {
    nested: true,
    keywords: SCALA,
    triple: true,
    at: true,
    single: Single::Char,
    ..BASE
};
static DART_RULES: Rules = Rules {
    keywords: DART,
    types: DART_TYPES,
    triple: true,
    at: true,
    ..BASE
};
static ZIG_RULES: Rules = Rules {
    block: None,
    keywords: ZIG,
    types: ZIG_TYPES,
    at: true,
    ..BASE
};
static PROTO_RULES: Rules = Rules {
    keywords: PROTO,
    types: PROTO_TYPES,
    calls: false,
    ..BASE
};
static JS_RULES: Rules = Rules {
    keywords: JS,
    types: JS_TYPES,
    backtick: true,
    at: true,
    regex: true,
    ..BASE
};
static PYTHON_RULES: Rules = Rules {
    keywords: PYTHON,
    types: PYTHON_TYPES,
    triple: true,
    at: true,
    ..HASH
};
static RUBY_RULES: Rules = Rules {
    keywords: RUBY,
    at: true,
    regex: true,
    ..HASH
};
static PHP_RULES: Rules = Rules {
    line: &["//", "#"],
    keywords: PHP,
    types: PHP_TYPES,
    dollar: true,
    ignore_case: true,
    ..BASE
};
static LUA_RULES: Rules = Rules {
    line: &["--"],
    block: Some(("--[[", "]]")),
    keywords: LUA,
    ..BASE
};
static ELIXIR_RULES: Rules = Rules {
    keywords: ELIXIR,
    triple: true,
    at: true,
    ..HASH
};
static SHELL_RULES: Rules = Rules {
    keywords: SHELL,
    caps: false,
    calls: false,
    dollar: true,
    ..HASH
};
static POWERSHELL_RULES: Rules = Rules {
    block: Some(("<#", "#>")),
    keywords: POWERSHELL,
    dollar: true,
    ignore_case: true,
    ..HASH
};
static DOCKER_RULES: Rules = Rules {
    keywords: SHELL,
    caps: false,
    calls: false,
    dollar: true,
    ..HASH
};
static MAKE_RULES: Rules = Rules {
    keywords: MAKE,
    caps: false,
    calls: false,
    dollar: true,
    keys: true,
    ..HASH
};
static SQL_RULES: Rules = Rules {
    line: &["--"],
    keywords: SQL,
    types: SQL_TYPES,
    caps: false,
    ignore_case: true,
    ..BASE
};
static GRAPHQL_RULES: Rules = Rules {
    keywords: GRAPHQL,
    triple: true,
    at: true,
    dollar: true,
    calls: false,
    ..HASH
};
static HCL_RULES: Rules = Rules {
    line: &["#", "//"],
    block: Some(("/*", "*/")),
    keywords: HCL,
    caps: false,
    single: Single::No,
    keys: true,
    ..BASE
};
static NIX_RULES: Rules = Rules {
    block: Some(("/*", "*/")),
    keywords: NIX,
    caps: false,
    calls: false,
    single: Single::No,
    keys: true,
    ..HASH
};
static JSON_RULES: Rules = Rules {
    line: &["//"],
    block: Some(("/*", "*/")),
    single: Single::No,
    ..DATA
};
static TOML_RULES: Rules = Rules {
    triple: true,
    ..DATA
};
static YAML_RULES: Rules = DATA;
static CONF_RULES: Rules = Rules {
    dollar: true,
    single: Single::No,
    ..DATA
};
static CSS_RULES: Rules = Rules {
    keywords: CSS,
    caps: false,
    at: true,
    dollar: true,
    keys: true,
    ..BASE
};

fn rules(l: Lang) -> &'static Rules {
    match l {
        Lang::Rust => &RUST_RULES,
        Lang::C => &C_RULES,
        Lang::CSharp => &CSHARP_RULES,
        Lang::Go => &GO_RULES,
        Lang::Java => &JAVA_RULES,
        Lang::Kotlin => &KOTLIN_RULES,
        Lang::Swift => &SWIFT_RULES,
        Lang::Scala => &SCALA_RULES,
        Lang::Dart => &DART_RULES,
        Lang::Zig => &ZIG_RULES,
        Lang::Proto => &PROTO_RULES,
        Lang::Js | Lang::Component | Lang::Html | Lang::Markdown => &JS_RULES,
        Lang::Python => &PYTHON_RULES,
        Lang::Ruby => &RUBY_RULES,
        Lang::Php => &PHP_RULES,
        Lang::Lua => &LUA_RULES,
        Lang::Elixir => &ELIXIR_RULES,
        Lang::Shell => &SHELL_RULES,
        Lang::PowerShell => &POWERSHELL_RULES,
        Lang::Docker => &DOCKER_RULES,
        Lang::Make => &MAKE_RULES,
        Lang::Sql => &SQL_RULES,
        Lang::GraphQl => &GRAPHQL_RULES,
        Lang::Hcl => &HCL_RULES,
        Lang::Nix => &NIX_RULES,
        Lang::Json => &JSON_RULES,
        Lang::Toml => &TOML_RULES,
        Lang::Yaml => &YAML_RULES,
        Lang::Conf => &CONF_RULES,
        Lang::Css => &CSS_RULES,
    }
}

/// Spans in order; neighbours of one kind merge.
#[derive(Default)]
struct Out {
    v: Vec<Span>,
}

impl Out {
    /// Everything up to `e` that has no span yet is `t`.
    fn to(&mut self, e: usize, t: Tok) {
        let s = self.at();
        if e <= s {
            return;
        }
        if let Some(last) = self.v.last_mut()
            && last.2 == t
        {
            last.1 = e;
            return;
        }
        self.v.push((s, e, t));
    }

    fn at(&self) -> usize {
        self.v.last().map_or(0, |s| s.1)
    }

    /// `s..e` is `t`, plain text before it.
    fn put(&mut self, s: usize, e: usize, t: Tok) {
        self.to(s, Tok::Plain);
        self.to(e, t);
    }
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// End of the identifier that starts at `i`; `dash` allows `-` inside (CSS, shell-ish names).
fn ident_end(line: &str, i: usize, dash: bool) -> usize {
    line[i..]
        .char_indices()
        .find(|&(_, c)| !(is_ident(c) || (dash && c == '-')))
        .map_or(line.len(), |(o, _)| i + o)
}

/// Splits `line` into coloured spans (byte ranges, in order, covering the whole line).
pub fn spans(lang: Lang, line: &str, st: &mut State) -> Vec<Span> {
    let mut out = Out::default();
    match lang {
        Lang::Markdown => markdown(line, st, &mut out),
        Lang::Html => html(line, st, &mut out),
        Lang::Component if *st == State::Tag || line.trim_start().starts_with('<') => {
            html(line, st, &mut out);
        }
        _ => code(lang, line, st, &mut out),
    }
    out.to(line.len(), Tok::Plain);
    out.v
}

/// Finishes a string or comment carried from the line before. Returns where normal text goes
/// on, or None when the whole line belongs to it.
fn carried(r: &Rules, line: &str, st: &mut State, out: &mut Out) -> Option<usize> {
    let end = match *st {
        State::Block(depth) => {
            let (e, left) = block_end(r, line, 0, depth);
            out.to(e, Tok::Comment);
            if left > 0 {
                *st = State::Block(left);
                return None;
            }
            e
        }
        State::Str(close) => match string_end(line.as_bytes(), 0, close) {
            Some(e) => {
                out.to(e, Tok::String);
                e
            }
            None => {
                out.to(line.len(), Tok::String);
                return None;
            }
        },
        State::Normal | State::Fence(..) | State::Tag => return Some(0),
    };
    *st = State::Normal;
    Some(end)
}

/// Scans a block comment from `i` at `depth`: (where it ends, depth left at the end).
fn block_end(r: &Rules, line: &str, mut i: usize, mut depth: u8) -> (usize, u8) {
    let Some((open, close)) = r.block else {
        return (i, 0);
    };
    while i < line.len() {
        let rest = &line[i..];
        if rest.starts_with(close) {
            i += close.len();
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return (i, 0);
            }
        } else if r.nested && rest.starts_with(open) {
            i += open.len();
            depth = depth.saturating_add(1);
        } else {
            i += rest.chars().next().map_or(1, char::len_utf8);
        }
    }
    (line.len(), depth)
}

/// End (exclusive) of a string whose body starts at `i`.
fn string_end(b: &[u8], mut i: usize, close: Close) -> Option<usize> {
    while i < b.len() {
        match close {
            Close::Triple(q) if b[i..].starts_with(&[q, q, q]) => return Some(i + 3),
            Close::Quote(q) if b[i] == q => return Some(i + 1),
            Close::Hash(n) => {
                let n = usize::from(n);
                if b[i] == b'"' && b.len() > i + n && b[i + 1..=i + n].iter().all(|&c| c == b'#') {
                    return Some(i + 1 + n);
                }
                i += 1;
                continue;
            }
            _ => {}
        }
        i += if b[i] == b'\\' { 2 } else { 1 };
    }
    None
}

fn boundary(line: &str, mut i: usize) -> usize {
    i = i.min(line.len());
    while !line.is_char_boundary(i) {
        i += 1;
    }
    i
}

fn code(lang: Lang, line: &str, st: &mut State, out: &mut Out) {
    let r = rules(lang);
    let b = line.as_bytes();
    let Some(mut i) = carried(r, line, st, out) else {
        return;
    };
    let lead = line.len() - line.trim_start().len();
    if i == 0 {
        i = lead;
        // Lines with a meaning of their own.
        let first = &line[lead..];
        if matches!(lang, Lang::C | Lang::CSharp) && first.starts_with('#') {
            let e = ident_end(line, boundary(line, lead + 1), false);
            out.put(lead, e, Tok::Attr);
            if let Some(o) = line[e..].find('<')
                && first.starts_with("#include")
            {
                out.put(e + o, line.len(), Tok::String);
                return;
            }
            i = e;
        } else if lang == Lang::Docker {
            let e = ident_end(line, lead, false);
            if DOCKER
                .iter()
                .any(|k| k.eq_ignore_ascii_case(&line[lead..e]))
            {
                out.put(lead, e, Tok::Keyword);
                i = e;
            }
        } else if matches!(lang, Lang::Toml | Lang::Conf)
            && first.starts_with('[')
            && let Some(o) = line.rfind(']')
        {
            out.put(lead, o + 1, Tok::Type);
            i = o + 1;
        } else if r.keys
            && let Some(e) = key_end(lang, line, lead)
        {
            let s = lead
                + if lang == Lang::Yaml {
                    dash_len(&line[lead..])
                } else {
                    0
                };
            out.put(s, e, Tok::Key);
            i = e;
        }
    }
    while i < b.len() {
        let rest = &line[i..];
        let c = b[i];
        // Comments.
        if let Some((open, _)) = r.block
            && rest.starts_with(open)
        {
            let (e, left) = block_end(r, line, i + open.len(), 1);
            out.put(i, e, Tok::Comment);
            if left > 0 {
                *st = State::Block(left);
                return;
            }
            i = e;
            continue;
        }
        if r.line.iter().any(|m| rest.starts_with(m)) && comment_starts(lang, b, i) {
            out.put(i, b.len(), Tok::Comment);
            return;
        }
        // Rust attributes: `#[derive(Debug)]`.
        if lang == Lang::Rust && (rest.starts_with("#[") || rest.starts_with("#![")) {
            let e = line[i..].find(']').map_or(b.len(), |o| i + o + 1);
            out.put(i, e, Tok::Attr);
            i = e;
            continue;
        }
        // Raw strings: r"..", r#".."#, br".."
        if lang == Lang::Rust
            && matches!(c, b'r' | b'b')
            && !ident_before(line, i)
            && let Some((body, close)) = raw_open(&b[i..])
        {
            match string_end(b, i + body, close) {
                Some(e) => {
                    out.put(i, e, Tok::String);
                    i = e;
                }
                None => {
                    out.put(i, b.len(), Tok::String);
                    *st = State::Str(close);
                    return;
                }
            }
            continue;
        }
        if r.triple && (rest.starts_with("\"\"\"") || rest.starts_with("'''")) {
            let close = Close::Triple(c);
            match string_end(b, i + 3, close) {
                Some(e) => {
                    let e = boundary(line, e);
                    out.put(i, e, Tok::String);
                    i = e;
                }
                None => {
                    out.put(i, b.len(), Tok::String);
                    *st = State::Str(close);
                    return;
                }
            }
            continue;
        }
        if c == b'\'' && r.single == Single::Char && !is_char_literal(&b[i..]) {
            // A lifetime, or an apostrophe.
            let e = ident_end(line, i + 1, false);
            out.put(i, e, if e > i + 1 { Tok::Attr } else { Tok::Plain });
            i = e;
            continue;
        }
        let quote =
            c == b'"' || (c == b'\'' && r.single != Single::No) || (c == b'`' && r.backtick);
        if quote {
            match string_end(b, i + 1, Close::Quote(c)) {
                Some(e) => {
                    let e = boundary(line, e);
                    // A quoted JSON or JS name before `:` is a key.
                    let key = matches!(lang, Lang::Json | Lang::Yaml)
                        && line[e..].trim_start().starts_with(':');
                    out.put(i, e, if key { Tok::Key } else { Tok::String });
                    i = e;
                }
                None => {
                    out.put(i, b.len(), Tok::String);
                    if c == b'`' || (r.multiline && c == b'"') {
                        *st = State::Str(Close::Quote(c));
                    }
                    return;
                }
            }
            continue;
        }
        if c == b'/'
            && r.regex
            && regex_can_start(line, i)
            && let Some(e) = regex_end(b, i)
        {
            let e = boundary(line, e);
            out.put(i, e, Tok::String);
            i = e;
            continue;
        }
        if (c == b'@' && r.at) || (c == b'$' && r.dollar) {
            let mut s = i + 1;
            // `${NAME}`, `$(NAME)` in Make, `@import` in Zig, `@@x` in Ruby.
            let braced = c == b'$' && matches!(b.get(s), Some(b'{')) && lang != Lang::Css;
            if braced || (c == b'@' && b.get(s) == Some(&b'@')) {
                s += 1;
            }
            let mut e = ident_end(line, boundary(line, s), lang == Lang::Css);
            // `${x:-default}`, `${#x}`: up to the brace.
            if braced && let Some(o) = line[s..].find('}') {
                e = s + o + 1;
            }
            // `$1`, `$?`, `$@` in shells.
            if e == s && c == b'$' && b.get(s).is_some_and(|c| b"?@#*!$-".contains(c)) {
                e = s + 1;
            }
            let t = if e > s { Tok::Attr } else { Tok::Plain };
            out.put(i, e, t);
            i = e;
            continue;
        }
        if lang == Lang::Css && matches!(c, b'.' | b'#') {
            // `.class`, `#id`, `#fff`.
            let e = ident_end(line, i + 1, true);
            let name = &line[i + 1..e];
            if name.starts_with(|c: char| c.is_ascii_digit()) && c == b'.' {
                out.put(i, e, Tok::Number);
            } else if !name.is_empty() {
                let hex = c == b'#'
                    && matches!(name.len(), 3 | 4 | 6 | 8)
                    && name.bytes().all(|c| c.is_ascii_hexdigit());
                out.put(i, e, if hex { Tok::Number } else { Tok::Type });
            }
            i = e;
            continue;
        }
        // Numbers (not inside identifiers).
        if c.is_ascii_digit() && !ident_before(line, i) {
            let e = number_end(b, i);
            out.put(i, e, Tok::Number);
            i = e;
            continue;
        }
        let ch = rest.chars().next().unwrap_or(' ');
        if is_ident(ch) {
            let e = ident_end(line, i, lang == Lang::Css);
            let word = &line[i..e];
            let has = |set: &[&str]| {
                if r.ignore_case {
                    set.iter().any(|k| k.eq_ignore_ascii_case(word))
                } else {
                    set.contains(&word)
                }
            };
            let next = b.get(e).copied();
            if lang == Lang::Rust && next == Some(b'!') && b.get(e + 1) != Some(&b'=') {
                out.put(i, e + 1, Tok::Func);
                i = e + 1;
                continue;
            }
            let t = if has(r.keywords) {
                Tok::Keyword
            } else if has(r.types) {
                Tok::Type
            } else if r.calls && next == Some(b'(') {
                Tok::Func
            } else if r.caps && ch.is_uppercase() {
                let constant = word.len() > 1
                    && word
                        .chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
                if constant { Tok::Number } else { Tok::Type }
            } else {
                Tok::Plain
            };
            out.put(i, e, t);
            i = e;
            continue;
        }
        i += ch.len_utf8();
    }
}

fn ident_before(line: &str, i: usize) -> bool {
    line[..i].chars().next_back().is_some_and(is_ident)
}

/// Whether the comment marker at `i` is one: `#` in scripts and configuration needs a blank
/// before it (`$#`, `a#b`, `${#x}` and URLs are not comments), `//` must not follow `:`.
fn comment_starts(lang: Lang, b: &[u8], i: usize) -> bool {
    let before = i.checked_sub(1).map(|k| b[k]);
    match b[i] {
        b'#' if matches!(
            lang,
            Lang::Shell | Lang::Conf | Lang::Yaml | Lang::Docker | Lang::Make | Lang::PowerShell
        ) =>
        {
            before.is_none_or(|c| c.is_ascii_whitespace() || c == b';')
        }
        b'#' if lang == Lang::Php => b.get(i + 1) != Some(&b'['),
        // `https://` in an unquoted CSS url().
        b'/' if lang == Lang::Css => before != Some(b':'),
        _ => true,
    }
}

/// `r`, `br` or `b` raw string openers: (length of the opener, what closes it).
fn raw_open(b: &[u8]) -> Option<(usize, Close)> {
    let mut i = usize::from(b[0] == b'b');
    if b.get(i) != Some(&b'r') {
        return None;
    }
    i += 1;
    let hashes = b[i..].iter().take_while(|&&c| c == b'#').count();
    if b.get(i + hashes) != Some(&b'"') {
        return None;
    }
    Some((i + hashes + 1, Close::Hash(hashes.min(255) as u8)))
}

fn number_end(b: &[u8], mut j: usize) -> usize {
    let hex = b[j] == b'0' && b.get(j + 1).is_some_and(|c| matches!(c, b'x' | b'X'));
    j += 1;
    while j < b.len() {
        let c = b[j];
        let part = c.is_ascii_alphanumeric()
            || c == b'_'
            || c == b'%'
            // A decimal point, not a range or a method call.
            || (c == b'.' && b.get(j + 1).is_some_and(u8::is_ascii_digit))
            || (matches!(c, b'+' | b'-')
                && !hex
                && matches!(b[j - 1], b'e' | b'E')
                && b.get(j + 1).is_some_and(u8::is_ascii_digit));
        if !part {
            break;
        }
        j += 1;
        if c == b'%' {
            break;
        }
    }
    j
}

/// `'x'`, `'\n'`, `'\u{..}'`: a char literal, not a lifetime.
fn is_char_literal(b: &[u8]) -> bool {
    if b.len() >= 3 && b[1] != b'\\' && b[2] == b'\'' {
        return true;
    }
    if b.len() >= 4 && b[1] == b'\\' {
        return b[2..].iter().take(10).any(|&c| c == b'\'');
    }
    // A multibyte char: 'é'.
    if b.len() >= 3 && b[1] >= 0x80 {
        let n = b[1..].iter().take_while(|&&c| c >= 0x80).count();
        return n <= 4 && b.get(1 + n) == Some(&b'\'');
    }
    false
}

/// A `/` that can open a regular expression: nothing a division could follow stands before it.
fn regex_can_start(line: &str, i: usize) -> bool {
    let before = line[..i].trim_end();
    if before.is_empty() || before.ends_with("return") {
        return true;
    }
    before.ends_with([
        '=', '(', ',', ':', '[', '!', '&', '|', '?', '{', '}', ';', '~',
    ])
}

fn regex_end(b: &[u8], i: usize) -> Option<usize> {
    if matches!(b.get(i + 1), Some(b'/' | b'*' | b' ') | None) {
        return None;
    }
    let mut class = false;
    let mut j = i + 1;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 1,
            b'[' => class = true,
            b']' => class = false,
            b'/' if !class => {
                j += 1;
                while b.get(j).is_some_and(u8::is_ascii_alphabetic) {
                    j += 1;
                }
                return Some(j);
            }
            _ => {}
        }
        j += 1;
    }
    None
}

/// `- ` list markers opening a YAML line.
fn dash_len(s: &str) -> usize {
    let mut n = 0;
    while s[n..].starts_with("- ") {
        n += 2;
        n += s[n..].len() - s[n..].trim_start().len();
    }
    n
}

/// End of the key that opens a line (`name:`, `name =`, `prop: value`), if it opens with one.
fn key_end(lang: Lang, line: &str, lead: usize) -> Option<usize> {
    let s = lead
        + if lang == Lang::Yaml {
            dash_len(&line[lead..])
        } else {
            0
        };
    let rest = &line[s..];
    if rest.starts_with(['"', '\'']) {
        return None; // quoted keys are found by their colon
    }
    let end = rest
        .char_indices()
        .find(|&(_, c)| !(is_ident(c) || matches!(c, '-' | '.' | '/' | '%')))
        .map_or(rest.len(), |(o, _)| o);
    if end == 0 {
        return None;
    }
    let after = rest[end..].trim_start();
    let ok = match lang {
        // `a:hover {` is a selector, `color: red` a property.
        Lang::Css => {
            after.starts_with(':')
                && !line.trim_end().ends_with('{')
                && !line.trim_end().ends_with(',')
        }
        Lang::Yaml => after == ":" || after.starts_with(": "),
        Lang::Make => {
            (after.starts_with(':')
                || after.starts_with('=')
                || after.starts_with("?=")
                || after.starts_with("+="))
                && !line.starts_with('\t')
        }
        Lang::Json => false,
        Lang::Conf => after.starts_with('=') || after.starts_with(": "),
        _ => after.starts_with('=') && !after.starts_with("=="),
    };
    ok.then_some(s + end)
}

/// Tags, attribute names and values, comments, entities.
fn html(line: &str, st: &mut State, out: &mut Out) {
    let b = line.as_bytes();
    let mut i = 0;
    let mut in_tag = *st == State::Tag;
    let mut comment = matches!(*st, State::Block(_));
    *st = State::Normal;
    while i < b.len() {
        let rest = &line[i..];
        if comment {
            let e = rest.find("-->").map(|o| i + o + 3);
            out.put(i, e.unwrap_or(b.len()), Tok::Comment);
            let Some(e) = e else {
                *st = State::Block(1);
                return;
            };
            comment = false;
            i = e;
            continue;
        }
        if in_tag {
            let c = b[i];
            if c == b'>' {
                in_tag = false;
                i += 1;
            } else if matches!(c, b'"' | b'\'') {
                let e = b[i + 1..]
                    .iter()
                    .position(|&x| x == c)
                    .map_or(b.len(), |o| i + 2 + o);
                out.put(i, e, Tok::String);
                i = e;
            } else {
                let e = name_end(line, i);
                if e > i {
                    out.put(i, e, Tok::Key);
                    i = e;
                } else {
                    i += rest.chars().next().map_or(1, char::len_utf8);
                }
            }
            continue;
        }
        if rest.starts_with("<!--") {
            comment = true;
            continue;
        }
        if b[i] == b'<' {
            let s = i + 1 + usize::from(matches!(b.get(i + 1), Some(b'/' | b'!' | b'?')));
            let e = name_end(line, s.min(b.len()));
            if e > s {
                out.put(s, e, Tok::Keyword);
                in_tag = true;
                i = e;
                continue;
            }
        }
        if b[i] == b'&'
            && let Some(o) = rest.find(';').filter(|&o| o > 1 && o <= 10)
            && rest[1..o]
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'#')
        {
            out.put(i, i + o + 1, Tok::Number);
            i += o + 1;
            continue;
        }
        i += rest.chars().next().map_or(1, char::len_utf8);
    }
    if in_tag {
        *st = State::Tag;
    }
}

fn name_end(line: &str, i: usize) -> usize {
    line[i..]
        .char_indices()
        .find(|&(_, c)| !(is_ident(c) || matches!(c, '-' | ':' | '.' | '@' | '#')))
        .map_or(line.len(), |(o, _)| i + o)
}

/// Headings, fences, inline code, links, quotes and list markers.
fn markdown(line: &str, st: &mut State, out: &mut Out) {
    let b = line.as_bytes();
    let lead = line.len() - line.trim_start().len();
    let body = &line[lead..];
    let mark = body.bytes().next().unwrap_or(0);
    let run = body.bytes().take_while(|&c| c == mark).count();
    if let State::Fence(c, n) = *st {
        out.to(b.len(), Tok::String);
        if mark == c && run >= usize::from(n) && body[run..].trim().is_empty() {
            *st = State::Normal;
        }
        return;
    }
    if matches!(mark, b'`' | b'~') && run >= 3 {
        out.to(b.len(), Tok::String);
        // "```x```" on one line is inline code.
        if !body[run..].contains('`') {
            *st = State::Fence(mark, run.min(255) as u8);
        }
        return;
    }
    if mark == b'#' && run <= 6 && matches!(b.get(lead + run), Some(b' ') | None) {
        out.to(b.len(), Tok::Keyword);
        return;
    }
    if mark == b'>' {
        out.to(b.len(), Tok::Comment);
        return;
    }
    let mut i = lead;
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    let marker = match mark {
        b'-' | b'*' | b'+' if body[1..].starts_with(' ') => 1,
        _ if digits > 0 && body[digits..].starts_with(". ") => digits + 1,
        _ => 0,
    };
    if marker > 0 {
        out.put(lead, lead + marker, Tok::Attr);
        i = lead + marker;
    }
    while i < b.len() {
        let rest = &line[i..];
        if b[i] == b'`' {
            let n = rest.bytes().take_while(|&c| c == b'`').count();
            if let Some(o) = rest[n..].find(&rest[..n]) {
                let e = i + n + o + n;
                out.put(i, e, Tok::String);
                i = e;
                continue;
            }
            i += n;
            continue;
        }
        if rest.starts_with("](")
            && let Some(o) = rest.find(')')
        {
            out.put(i + 2, i + o, Tok::Func);
            i += o;
            continue;
        }
        if rest.starts_with("https://") || rest.starts_with("http://") {
            let e = rest
                .find(|c: char| c.is_whitespace() || matches!(c, ')' | '>' | '"'))
                .map_or(b.len(), |o| i + o);
            out.put(i, e, Tok::Func);
            i = e;
            continue;
        }
        i += rest.chars().next().map_or(1, char::len_utf8);
    }
}

#[cfg(test)]
mod tests;
