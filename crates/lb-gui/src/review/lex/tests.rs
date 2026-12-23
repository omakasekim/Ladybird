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
    for (path, want) in [
        ("src/main.rs", Some(Lang::Rust)),
        ("a/b/App.TSX", Some(Lang::Js)),
        ("Makefile", Some(Lang::Make)),
        ("deploy/Dockerfile.prod", Some(Lang::Docker)),
        ("x.py", Some(Lang::Python)),
        ("문서/스크립트.sh", Some(Lang::Shell)),
        ("cmd/main.go", Some(Lang::Go)),
        ("App.vue", Some(Lang::Component)),
        ("ci.yml", Some(Lang::Yaml)),
        ("Cargo.lock", Some(Lang::Toml)),
        ("README.md", Some(Lang::Markdown)),
        ("site.css", Some(Lang::Css)),
        ("main.tf", Some(Lang::Hcl)),
        ("README", None),
        ("image.png", None),
    ] {
        assert_eq!(lang_for(path), want, "{path}");
    }
}

#[test]
fn rust_line() {
    let line = "pub fn f<'a>(x: &'a str) -> u32 { let c = 'x'; 42 } // done";
    let v = toks(Lang::Rust, line);
    assert_eq!(of(&v, Tok::Keyword), ["pub", "fn", "let"]);
    assert_eq!(of(&v, Tok::Type), ["str", "u32"]);
    assert_eq!(of(&v, Tok::Attr), ["'a", "'a"]);
    assert_eq!(of(&v, Tok::String), ["'x'"]);
    assert_eq!(of(&v, Tok::Number), ["42"]);
    assert_eq!(of(&v, Tok::Comment), ["// done"]);
    // Spans cover the line exactly, in order.
    let joined: String = v.iter().map(|(s, _)| s.as_str()).collect();
    assert_eq!(joined, line);
}

#[test]
fn rust_raw_strings_macros_attributes_and_ranges() {
    let v = toks(
        Lang::Rust,
        r##"#[test] println!("{}", r#"a "q" b"#); for i in 0..10 { Some(MAX_LEN) }"##,
    );
    assert_eq!(of(&v, Tok::Attr), ["#[test]"]);
    assert_eq!(of(&v, Tok::Func), ["println!", "Some"]);
    assert_eq!(of(&v, Tok::String), ["\"{}\"", "r#\"a \"q\" b\"#"]);
    assert_eq!(of(&v, Tok::Number), ["0", "10", "MAX_LEN"]);
    // `a != b` is not a macro.
    let v = toks(Lang::Rust, "if a != b {}");
    assert!(of(&v, Tok::Func).is_empty());
    // A raw string and a plain one over two lines.
    let mut st = State::Normal;
    spans(Lang::Rust, "let s = r#\"one", &mut st);
    assert_eq!(st, State::Str(Close::Hash(1)));
    let s = spans(Lang::Rust, "two\"#; let", &mut st);
    assert_eq!(s[0], (0, 5, Tok::String));
    assert_eq!(st, State::Normal);
    spans(Lang::Rust, "bail!(\"first \\", &mut st);
    assert_eq!(st, State::Str(Close::Quote(b'"')));
    let s = spans(Lang::Rust, "    second\");", &mut st);
    assert_eq!(s[0], (0, 11, Tok::String));
}

#[test]
fn nested_block_comments() {
    let mut st = State::Normal;
    spans(Lang::Rust, "/* a /* b", &mut st);
    assert_eq!(st, State::Block(2));
    spans(Lang::Rust, "c */ still", &mut st);
    assert_eq!(st, State::Block(1));
    let s = spans(Lang::Rust, "d */ let", &mut st);
    assert_eq!(s[0], (0, 4, Tok::Comment));
    assert_eq!(st, State::Normal);
    // C comments do not nest.
    let mut st = State::Normal;
    spans(Lang::C, "/* a /* b */ int x;", &mut st);
    assert_eq!(st, State::Normal);
}

#[test]
fn strings_with_escapes_and_korean() {
    let v = toks(Lang::Js, r#"const s = "a \"q\" 한글"; let t = `x`;"#);
    assert_eq!(of(&v, Tok::String), [r#""a \"q\" 한글""#, "`x`"]);
    let v = toks(Lang::Rust, "let 이름 = \"값\";");
    assert_eq!(of(&v, Tok::String), ["\"값\""]);
}

#[test]
fn js_templates_regexes_and_divisions() {
    let mut st = State::Normal;
    spans(Lang::Js, "const q = `select", &mut st);
    assert_eq!(st, State::Str(Close::Quote(b'`')));
    let s = spans(Lang::Js, "from t`;", &mut st);
    assert_eq!(s[0], (0, 7, Tok::String));
    // Quotes inside a regex do not open a string.
    let v = toks(Lang::Js, r#"x = s.replace(/["'/]/g, "") / 2; // d"#);
    assert_eq!(of(&v, Tok::String), [r#"/["'/]/g"#, "\"\""]);
    assert_eq!(of(&v, Tok::Number), ["2"]);
    assert_eq!(of(&v, Tok::Comment), ["// d"]);
    let v = toks(Lang::Js, "const r = a / b / c;");
    assert!(of(&v, Tok::String).is_empty());
}

#[test]
fn block_comments_carry_over_lines() {
    let mut st = State::Normal;
    let a = spans(Lang::C, "int x; /* start", &mut st);
    assert_eq!(st, State::Block(1));
    assert_eq!(a.last().map(|s| s.2), Some(Tok::Comment));
    let b = spans(Lang::C, "still comment", &mut st);
    assert_eq!(b, vec![(0, 13, Tok::Comment)]);
    let c = spans(Lang::C, "end */ return 1;", &mut st);
    assert_eq!(st, State::Normal);
    assert_eq!(c[0], (0, 6, Tok::Comment));
    assert!(c.iter().any(|s| s.2 == Tok::Keyword));
}

#[test]
fn python_triple_quotes_decorators_and_comments() {
    let mut st = State::Normal;
    let _ = spans(Lang::Python, "def f():  \"\"\"doc", &mut st);
    assert_eq!(st, State::Str(Close::Triple(b'"')));
    let s = spans(Lang::Python, "end\"\"\" # c", &mut st);
    assert_eq!(st, State::Normal);
    assert_eq!(s[0].2, Tok::String);
    assert_eq!(s.last().map(|s| s.2), Some(Tok::Comment));
    let v = toks(Lang::Python, "@dataclass");
    assert_eq!(of(&v, Tok::Attr), ["@dataclass"]);
}

#[test]
fn shell_dollar_hash_is_not_a_comment() {
    let v = toks(
        Lang::Shell,
        "if [ $# -gt 0 ]; then echo ${#x} \"$HOME\" $NAME ${PATH}; fi # real",
    );
    assert_eq!(of(&v, Tok::Comment), ["# real"]);
    assert_eq!(of(&v, Tok::Keyword), ["if", "then", "fi"]);
    assert_eq!(of(&v, Tok::Attr), ["$#", "${#x}", "$NAME", "${PATH}"]);
}

#[test]
fn keys_in_configuration() {
    let v = toks(Lang::Toml, "[dependencies]");
    assert_eq!(of(&v, Tok::Type), ["[dependencies]"]);
    let v = toks(Lang::Toml, "serde = { version = \"1\" } # json");
    assert_eq!(of(&v, Tok::Key), ["serde"]);
    assert_eq!(of(&v, Tok::Comment), ["# json"]);
    let v = toks(Lang::Yaml, "  - name: build # step");
    assert_eq!(of(&v, Tok::Key), ["name"]);
    assert_eq!(of(&v, Tok::Comment), ["# step"]);
    let v = toks(Lang::Yaml, "    run: curl http://x/#frag");
    assert!(of(&v, Tok::Comment).is_empty(), "{v:?}");
    let v = toks(Lang::Json, r#"  "name": "x", "n": 3, "ok": true"#);
    assert_eq!(of(&v, Tok::Key), ["\"name\"", "\"n\"", "\"ok\""]);
    assert_eq!(of(&v, Tok::String), ["\"x\""]);
    assert_eq!(of(&v, Tok::Keyword), ["true"]);
    let v = toks(Lang::Make, "build: deps");
    assert_eq!(of(&v, Tok::Key), ["build"]);
    let v = toks(Lang::Docker, "FROM rust:1 AS b");
    assert_eq!(of(&v, Tok::Keyword), ["FROM"]);
}

#[test]
fn css_selectors_properties_and_colours() {
    let v = toks(Lang::Css, "  color: #ff8800; /* warm */");
    assert_eq!(of(&v, Tok::Key), ["color"]);
    assert_eq!(of(&v, Tok::Number), ["#ff8800"]);
    assert_eq!(of(&v, Tok::Comment), ["/* warm */"]);
    let v = toks(Lang::Css, ".btn-primary:hover {");
    assert_eq!(of(&v, Tok::Type), [".btn-primary"]);
    let v = toks(Lang::Css, "@media (min-width: 40em) {");
    assert_eq!(of(&v, Tok::Attr), ["@media"]);
}

#[test]
fn html_tags_attributes_and_comments() {
    let v = toks(
        Lang::Html,
        r#"<a href="/x" class='b'>T &amp; C</a> <!-- n -->"#,
    );
    assert_eq!(of(&v, Tok::Keyword), ["a", "a"]);
    assert_eq!(of(&v, Tok::Key), ["href", "class"]);
    assert_eq!(of(&v, Tok::String), ["\"/x\"", "'b'"]);
    assert_eq!(of(&v, Tok::Number), ["&amp;"]);
    assert_eq!(of(&v, Tok::Comment), ["<!-- n -->"]);
    // A tag and a comment over lines.
    let mut st = State::Normal;
    spans(Lang::Html, "<div", &mut st);
    assert_eq!(st, State::Tag);
    let s = spans(Lang::Html, "  id=\"x\">text", &mut st);
    assert!(s.iter().any(|s| s.2 == Tok::Key));
    assert_eq!(st, State::Normal);
    spans(Lang::Html, "<!-- a", &mut st);
    assert_eq!(st, State::Block(1));
    // Script lines of a component file are code.
    let v = toks(Lang::Component, "const x = ref(1);");
    assert_eq!(of(&v, Tok::Keyword), ["const"]);
    let v = toks(Lang::Component, "  <button @click=\"go\">");
    assert_eq!(of(&v, Tok::Keyword), ["button"]);
}

#[test]
fn markdown_headings_fences_and_links() {
    assert_eq!(toks(Lang::Markdown, "## Title")[0].1, Tok::Keyword);
    let v = toks(Lang::Markdown, "- use `lb` ([docs](https://x/y))");
    assert_eq!(of(&v, Tok::Attr), ["-"]);
    assert_eq!(of(&v, Tok::String), ["`lb`"]);
    assert_eq!(of(&v, Tok::Func), ["https://x/y"]);
    let mut st = State::Normal;
    spans(Lang::Markdown, "```rust", &mut st);
    assert_eq!(st, State::Fence(b'`', 3));
    assert_eq!(
        spans(Lang::Markdown, "# not a title", &mut st)[0].2,
        Tok::String
    );
    spans(Lang::Markdown, "```", &mut st);
    assert_eq!(st, State::Normal);
}

#[test]
fn other_languages_find_their_words() {
    let kw = |l, s| {
        let v = toks(l, s);
        of(&v, Tok::Keyword).join(" ")
    };
    assert_eq!(
        kw(Lang::Go, "func (s *S) Run() error { defer x() }"),
        "func defer"
    );
    assert_eq!(
        kw(Lang::Java, "@Override public final int size() {"),
        "public final"
    );
    assert_eq!(
        kw(Lang::Kotlin, "data class A(val x: Int)"),
        "data class val"
    );
    assert_eq!(
        kw(Lang::Swift, "guard let x = y else { return }"),
        "guard let else return"
    );
    assert_eq!(kw(Lang::CSharp, "using var s = Open();"), "using var");
    assert_eq!(
        kw(Lang::Php, "public function go($x) { RETURN 1; }"),
        "public function RETURN"
    );
    assert_eq!(kw(Lang::Elixir, "defp go(x), do: nil"), "defp do nil");
    assert_eq!(kw(Lang::Hcl, "resource \"a\" \"b\" {"), "resource");
    let v = toks(Lang::Php, "$name = 1;");
    assert_eq!(of(&v, Tok::Attr), ["$name"]);
    let v = toks(Lang::C, "#include <stdio.h>");
    assert_eq!(of(&v, Tok::Attr), ["#include"]);
    assert_eq!(of(&v, Tok::String), ["<stdio.h>"]);
}

#[test]
fn numbers_inside_identifiers_are_plain() {
    let v = toks(Lang::C, "int x2 = 0x1F + 3.5e-3;");
    assert_eq!(of(&v, Tok::Number), ["0x1F", "3.5e-3"]);
}

#[test]
fn sql_is_case_insensitive() {
    let v = toks(Lang::Sql, "SELECT id FROM t -- note");
    assert_eq!(of(&v, Tok::Keyword), ["SELECT", "FROM"]);
    assert_eq!(of(&v, Tok::Comment), ["-- note"]);
}

/// Every language, on fragments that open things and never close them, in every state: spans
/// cover the line exactly and stay on char boundaries.
#[test]
fn unterminated_and_odd_input_never_panics() {
    let lines = [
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
        "@",
        "@한",
        "$",
        "${",
        "${한",
        "#",
        "#[",
        "#한",
        "r#\"",
        "r#",
        "br",
        "b'",
        "<",
        "</",
        "<!",
        "<한",
        "<!--",
        "&",
        "&;",
        "`",
        "```",
        "[",
        "](",
        "-",
        "- ",
        "- - 한: x",
        "1.",
        "1..",
        "0x",
        "1e+",
        "/[",
        "x = /[한",
        "[한",
        "한:",
        ".한",
        "%",
        "> ",
        "//",
        "<#",
        "=",
        "\"한\\",
        "'''한",
        "a\\",
    ];
    let states = [
        State::Normal,
        State::Block(1),
        State::Block(255),
        State::Str(Close::Triple(b'"')),
        State::Str(Close::Quote(b'`')),
        State::Str(Close::Hash(2)),
        State::Fence(b'`', 3),
        State::Tag,
    ];
    for &lang in ALL {
        for line in lines {
            for state in states {
                let mut st = state;
                let s = spans(lang, line, &mut st);
                let mut at = 0;
                for (a, b, _) in &s {
                    assert_eq!(*a, at, "{lang:?} {line:?} {s:?}");
                    assert!(line.is_char_boundary(*b), "{lang:?} {line:?}");
                    at = *b;
                }
                assert_eq!(at, line.len(), "{lang:?} {line:?} {state:?}");
                let _ = spans(lang, line, &mut st);
            }
        }
    }
}
