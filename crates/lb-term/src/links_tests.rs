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
