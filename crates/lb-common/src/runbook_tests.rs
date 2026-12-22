use super::*;

fn vars(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn basic_steps_names_and_title() {
    let rb = parse(
        "# Release\n\nSome text.\n\n## Build it\n\n```bash\ncargo build\n```\n\n```python\nprint(1)\n```\n\n## Test\n```sh {name=tests timeout=10m}\ncargo test\n```\n",
    )
    .unwrap();
    assert_eq!(rb.title.as_deref(), Some("Release"));
    assert_eq!(rb.steps.len(), 2);
    assert_eq!(rb.steps[0].name, "build-it");
    assert_eq!(rb.steps[0].lang, Lang::Bash);
    assert_eq!(rb.steps[0].line, 7);
    assert_eq!(rb.steps[0].heading.as_deref(), Some("Build it"));
    assert_eq!(rb.steps[1].name, "tests");
    assert_eq!(rb.steps[1].timeout, Some(600.0));
    assert_eq!(rb.steps[1].index, 2);
    assert_eq!(rb.find("2"), Some(1));
    assert_eq!(rb.find("TESTS"), Some(1));
    assert_eq!(rb.find("build-it"), Some(0));
    assert_eq!(rb.find("3"), None);
    assert_eq!(rb.find("0"), None);
}

#[test]
fn info_string_attributes() {
    let rb = parse(
        "```zsh {name=build cwd=api env=FOO=1 env=\"BAR=a b\" timeout=1h30m expect_exit=0,3 confirm}\nmake\n```\n",
    )
    .unwrap();
    let s = &rb.steps[0];
    assert_eq!(s.name, "build");
    assert_eq!(s.cwd.as_deref(), Some("api"));
    assert_eq!(
        s.env,
        vec![("FOO".into(), "1".into()), ("BAR".into(), "a b".into())]
    );
    assert_eq!(s.timeout, Some(5400.0));
    assert_eq!(s.expect_exit, vec![0, 3]);
    assert!(s.confirm && !s.skip);
    // No space before the brace, pandoc style, #id.
    let rb = parse("```bash{name=x}\na\n```\n```{.sh #y skip}\nb\n```\n").unwrap();
    assert_eq!(rb.steps[0].name, "x");
    assert_eq!(rb.steps[1].name, "y");
    assert_eq!(rb.steps[1].lang, Lang::Sh);
    assert!(rb.steps[1].skip);
}

#[test]
fn attribute_errors_name_the_line() {
    let e = parse("text\n\n```sh {tiemout=3}\nx\n```\n").unwrap_err();
    assert_eq!(e.line, 3);
    assert!(e.message.contains("tiemout"), "{e}");
    assert!(parse("```sh {timeout=soon}\nx\n```").is_err());
    assert!(parse("```sh {env=NOVALUE}\nx\n```").is_err());
    assert!(parse("```sh {env=1X=2}\nx\n```").is_err());
    assert!(parse("```sh {expect_exit=ok}\nx\n```").is_err());
    assert!(parse("```sh {name=\"open}\nx\n```").is_err());
    assert!(parse("```sh {name=a}\nx\n```\n```sh {name=A}\ny\n```").is_err());
    assert!(parse("```sh {name=7}\nx\n```").is_err());
    assert!(parse("```sh {cwd}\nx\n```").is_err());
}

#[test]
fn nested_fences_are_content() {
    let src = "````markdown\nExample:\n```sh\nrm -rf /\n```\n````\n\n~~~bash\necho ```\n```\nstill inside\n~~~\n";
    let rb = parse(src).unwrap();
    assert_eq!(rb.steps.len(), 1);
    assert_eq!(rb.steps[0].script, "echo ```\n```\nstill inside");
    // A longer closing fence closes; a shorter one does not.
    let rb = parse("````sh\na\n```\nb\n`````\n").unwrap();
    assert_eq!(rb.steps[0].script, "a\n```\nb");
    // Backticks in a backtick info string: not a fence.
    let rb = parse("```sh `x`\necho hi\n```\n").unwrap();
    assert!(rb.steps.is_empty() || rb.steps[0].script != "echo hi");
}

#[test]
fn crlf_bom_and_list_indent() {
    let rb = parse(
        "\u{feff}# T\r\n\r\n1. Build:\r\n\r\n   ```sh\r\n   make\r\n     indented\r\n   ```\r\n",
    )
    .unwrap();
    assert_eq!(rb.title.as_deref(), Some("T"));
    assert_eq!(rb.steps[0].script, "make\n  indented");
    assert!(!rb.steps[0].script.contains('\r'));
    // Lone CR line endings too.
    let rb = parse("```sh\ra\rb\r```\r").unwrap();
    assert_eq!(rb.steps[0].script, "a\nb");
}

#[test]
fn korean_text_headings_and_values() {
    let rb = parse(
        "# 배포 절차\n\n## 빌드 하기\n\n```bash {env=\"MSG=안녕 하세요\"}\necho \"{{메시지}}\" 완료\n```\n\n## 빌드 하기\n```sh\necho 둘째\n```\n",
    )
    .unwrap();
    assert_eq!(rb.title.as_deref(), Some("배포 절차"));
    assert_eq!(rb.steps[0].name, "빌드-하기");
    assert_eq!(rb.steps[1].name, "빌드-하기-2");
    assert_eq!(rb.steps[0].env[0].1, "안녕 하세요");
    assert_eq!(rb.vars(), vec!["메시지".to_string()]);
    let s = substitute(&rb.steps[0].script, &vars(&[("메시지", "좋아요")])).unwrap();
    assert_eq!(s, "echo \"좋아요\" 완료");
    assert_eq!(rb.find("빌드-하기-2"), Some(1));
}

#[test]
fn console_blocks_run_only_dollar_lines() {
    let rb = parse(
        "```console\n$ echo one\none\n$ echo two \\\n> three\ntwo three\n$\n# not a command\n  $ ls\n```\n\n```console\njust output\n```\n",
    )
    .unwrap();
    assert_eq!(rb.steps.len(), 1, "an output-only console block is no step");
    assert_eq!(rb.steps[0].lang, Lang::Console);
    assert_eq!(rb.steps[0].script, "echo one\necho two \\\nthree\nls");
    assert_eq!(Lang::Console.shell("zsh"), "zsh");
    assert_eq!(Lang::Console.shell("fish"), "sh");
}

#[test]
fn empty_and_untagged_blocks_are_skipped() {
    let rb = parse(
        "```\nls\n```\n```sh\n\n```\n```text\nx\n```\n    ```sh\n    indented-fence\n    ```\n",
    )
    .unwrap();
    assert_eq!(rb.steps.len(), 1);
    assert_eq!(rb.steps[0].script, "indented-fence");
    // Unclosed fence runs to the end of the file.
    let rb = parse("```sh\necho tail").unwrap();
    assert_eq!(rb.steps[0].script, "echo tail");
}

#[test]
fn heading_inside_fence_is_not_a_heading() {
    let rb = parse("## Real\n```sh\n# just a comment\necho\n```\n```sh\necho 2\n```\n").unwrap();
    assert_eq!(rb.steps[0].name, "real");
    assert_eq!(rb.steps[1].name, "real-2");
    let rb = parse("```sh\necho\n```\n").unwrap();
    assert_eq!(rb.steps[0].name, "step-1");
}

#[test]
fn variables_scan_substitute_and_secrets() {
    let s = "git tag v{{version}} && echo {{ version }} {{api_token}} ${{ secrets.X }} \\{{lit}} {{bad name}}";
    assert_eq!(placeholders(s), vec!["version", "version", "api_token"]);
    let out = substitute(s, &vars(&[("version", "1.2"), ("api_token", "t0k")])).unwrap();
    assert_eq!(
        out,
        "git tag v1.2 && echo 1.2 t0k ${{ secrets.X }} {{lit}} {{bad name}}"
    );
    assert_eq!(substitute("{{x}}", &vars(&[])), Err("x".into()));
    assert!(is_secret("API_TOKEN") && is_secret("db_password") && is_secret("clientSecret"));
    assert!(!is_secret("version"));
}

#[test]
fn step_script_quotes_and_never_shows_secrets() {
    let rb =
        parse("```bash {cwd=\"sub dir\" env=A=it's env=T={{token}}}\necho {{token}} {{v}}\n```\n")
            .unwrap();
    let p = step_script(
        &rb.steps[0],
        1,
        &vars(&[("token", "s3cr3t"), ("v", "1")]),
        Path::new("/base"),
        "zsh",
        true,
    )
    .unwrap();
    assert_eq!(p.shell, "bash");
    assert_eq!(p.cwd, PathBuf::from("/base/sub dir"));
    assert!(p.script.starts_with("rm -f -- \"$0\""));
    assert!(p.script.contains("cd -- '/base/sub dir' || exit 1"));
    assert!(p.script.contains("export A='it'\\''s'"));
    assert!(p.script.contains("export T=s3cr3t"));
    assert!(p.script.ends_with("echo s3cr3t 1\n"));
    let header = p.script.split("cd -- ").next().unwrap();
    assert!(header.contains("[1/1]") && header.contains("{{token}}"));
    assert!(!header.contains("s3cr3t"));
    let e = step_script(&rb.steps[0], 1, &vars(&[]), Path::new("/b"), "sh", false);
    assert!(e.is_err());
}

#[test]
fn durations() {
    assert_eq!(parse_duration("90"), Some(90.0));
    assert_eq!(parse_duration("30s"), Some(30.0));
    assert_eq!(parse_duration("1h30m"), Some(5400.0));
    assert_eq!(parse_duration("1.5h"), Some(5400.0));
    assert_eq!(parse_duration("0"), None);
    assert_eq!(parse_duration("10x"), None);
    assert_eq!(parse_duration("5m3"), None);
}

#[test]
fn sidecar_paths_and_resume_point() {
    assert_eq!(
        sidecar_path(Path::new("/r/docs/release.md")),
        PathBuf::from("/r/docs/release.runbook.json")
    );
    let rb = parse("```sh\na\n```\n```sh {skip}\nb\n```\n```sh\nc\n```\n").unwrap();
    let mut sc = Sidecar::new(Path::new("/r/x.md"), "ab", &rb, "pane", 1.0);
    assert_eq!(sc.steps[1].state, StepState::Skipped);
    assert_eq!(sc.next_pending(), Some(0));
    sc.steps[0].state = StepState::Ok;
    assert_eq!(sc.next_pending(), Some(2));
    let j = serde_json::to_string(&sc).unwrap();
    let back: Sidecar = serde_json::from_str(&j).unwrap();
    assert_eq!(back, sc);
    assert!(j.contains("\"state\":\"ok\""));
    let fb = fallback_sidecar_path(Path::new("/h"), Path::new("/r/x.md"));
    assert!(fb.starts_with("/h/runbooks") && fb.to_string_lossy().ends_with(".runbook.json"));
}

#[test]
fn limits() {
    let mut s = String::new();
    for _ in 0..=MAX_STEPS {
        s.push_str("```sh\nx\n```\n");
    }
    assert!(parse(&s).unwrap_err().message.contains("more than"));
    assert!(parse(&"x".repeat(MAX_BYTES + 1)).is_err());
}

#[test]
fn shipped_examples_parse() {
    let rel = parse(include_str!("../../../examples/runbooks/release.md")).unwrap();
    let names: Vec<&str> = rel.steps.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "clean-tree",
            "lint",
            "tests",
            "changelog",
            "bump",
            "tag",
            "push"
        ]
    );
    assert_eq!(rel.vars(), vec!["version".to_string()]);
    assert!(rel.steps[5].confirm && rel.steps[6].confirm);
    assert_eq!(rel.steps[2].timeout, Some(2700.0));
    let on = parse(include_str!("../../../examples/runbooks/onboarding.md")).unwrap();
    assert_eq!(on.steps.len(), 6);
    assert!(
        on.vars()
            .iter()
            .any(|v| v == "registry_token" && is_secret(v))
    );
    let p = step_script(
        &on.steps[2],
        6,
        &vars(&[("repo_url", "u")]),
        Path::new("/b"),
        "zsh",
        false,
    )
    .unwrap();
    assert!(
        p.cwd.is_absolute() && !p.cwd.starts_with("/b"),
        "cwd=~: {:?}",
        p.cwd
    );
}

/// Junk built from the characters the parser cares about never panics (char boundaries,
/// unclosed fences and quotes).
#[test]
fn junk_never_panics() {
    const A: &[&str] = &[
        "`", "```", "~~~", "{", "}", "=", " ", "\n", "\r", "$ ", "> ", "#", "\\", "'", "\"", "sh",
        "console", "name", "env", "timeout", "{{", "}}", "한", "é", "\t", "skip", "confirm",
    ];
    let mut x: u64 = 0x2545_f491_4f6c_dd1d;
    for _ in 0..4000 {
        let mut s = String::new();
        let n = (x % 60) as usize;
        for _ in 0..n {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            s.push_str(A[(x % A.len() as u64) as usize]);
        }
        if let Ok(rb) = parse(&s) {
            for st in &rb.steps {
                let _ = st.vars();
                let _ = step_script(
                    st,
                    rb.steps.len(),
                    &BTreeMap::new(),
                    Path::new("/"),
                    "sh",
                    true,
                );
            }
        }
        let _ = substitute(&s, &vars(&[("a", "b")]));
    }
}
