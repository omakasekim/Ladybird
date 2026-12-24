//! `lb runbook`: real zsh and bash panes (OSC 133) in a temp home, inline mode, stop-on-fail,
//! --keep-going, variables (given and prompted, secrets masked), trust gating, resume with
//! --from/--resume, timeouts, and `lb plan` runbook tasks.

mod common;

use common::Server;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Output;

#[test]
#[ignore]
fn __serve() {
    common::serve_if_asked()
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn write(dir: &Path, name: &str, body: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    std::fs::canonicalize(p).unwrap()
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn sidecar(p: &Path) -> Value {
    let sc = p.with_file_name(format!(
        "{}.runbook.json",
        p.file_stem().unwrap().to_str().unwrap()
    ));
    serde_json::from_slice(&std::fs::read(&sc).unwrap()).unwrap()
}

fn states(v: &Value) -> Vec<String> {
    v["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["state"].as_str().unwrap().to_string())
        .collect()
}

fn trust(srv: &Server, p: &Path) {
    let o = srv.lb(&["runbook", "trust", "--yes", s(p)]);
    assert!(o.status.success(), "{}", text(&o));
}

const ZSH_BOOK: &str = "# Deploy 배포\n\n## Prepare\n\n```zsh {name=prep env=GREETING=안녕}\nmkdir -p out\nprint -r -- \"$GREETING {{who}}\" > out/a.txt\n```\n\n## Check in sub dir\n\n```console {cwd=out}\n$ test -f a.txt\n$ pwd > where.txt\n```\n\n## Expected failure\n\n```sh {expect_exit=3}\nexit 3\n```\n\n## Broken\n\n```bash {name=broken}\necho before >> out/log.txt\nfalse\necho after >> out/log.txt\n```\n\n## Last\n\n```sh {name=last}\necho last > out/last.txt\n```\n";

#[test]
fn zsh_pane_runs_steps_stops_on_failure_and_resumes() {
    let srv = Server::start("rb-zsh");
    let dir = srv.user.join("proj");
    let book = write(&dir, "deploy.md", ZSH_BOOK);
    trust(&srv, &book);

    let o = srv.lb(&[
        "runbook",
        "--shell",
        "/bin/zsh",
        "--var",
        "who=세계",
        s(&book),
    ]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    let v = sidecar(&book);
    assert_eq!(v["state"], "failed", "{v}");
    assert_eq!(v["mode"], "pane");
    assert_eq!(states(&v), ["ok", "ok", "ok", "failed", "pending"], "{v}");
    assert_eq!(v["steps"][2]["exit_code"], 3);
    assert_eq!(v["steps"][3]["exit_code"], 1);
    assert!(v["steps"][0]["duration_ms"].as_u64().is_some());
    assert_eq!(v["vars"]["who"], "세계");
    assert_eq!(
        std::fs::read_to_string(dir.join("out/a.txt")).unwrap(),
        "안녕 세계\n"
    );
    let where_ = std::fs::read_to_string(dir.join("out/where.txt")).unwrap();
    assert!(where_.trim().ends_with("/proj/out"), "{where_}");
    // set -e: the failing line stopped the step.
    assert_eq!(
        std::fs::read_to_string(dir.join("out/log.txt")).unwrap(),
        "before\n"
    );
    assert!(!dir.join("out/last.txt").exists());

    // The steps ran in one dedicated pane, labelled after the file, with OSC 133 blocks.
    let pane = v["pane"].as_str().unwrap().to_string();
    let p = srv.pane(&pane);
    assert_eq!(p["label"], "runbook-deploy", "{p}");
    let blocks = srv.call("pane.blocks", json!({ "target": pane }));
    let codes: Vec<i64> = blocks["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["command"].as_str().is_some_and(|c| c.contains("-e")))
        .filter_map(|b| b["exit_code"].as_i64())
        .collect();
    assert_eq!(codes, [0, 0, 3, 1], "{blocks}");
    // Step scripts delete themselves.
    let left: Vec<_> = std::fs::read_dir(srv.home.join("runbooks/steps"))
        .unwrap()
        .collect();
    assert!(left.is_empty(), "{left:?}");

    // status reads the sidecar (no server needed) and lists the newest runbook.
    let st = srv.json(&["runbook", "status"]);
    assert_eq!(st["file"], s(&book));
    let human = text(&srv.lb(&["runbook", "status", s(&book)]));
    assert!(
        human.contains("✗  4 broken") && human.contains("·  5 last"),
        "{human}"
    );

    // Fix the step outside the runbook and resume from it: same pane, earlier results kept,
    // the variable value comes from the last run.
    let fixed = ZSH_BOOK.replace("false\n", "true\n");
    std::fs::write(&book, fixed).unwrap();
    let o = srv.lb(&[
        "runbook",
        "--shell",
        "/bin/zsh",
        "--from",
        "broken",
        s(&book),
    ]);
    assert_eq!(
        o.status.code(),
        Some(3),
        "changed file must be re-trusted: {}",
        text(&o)
    );
    trust(&srv, &book);
    let o = srv.lb(&[
        "runbook",
        "--shell",
        "/bin/zsh",
        "--from",
        "broken",
        s(&book),
    ]);
    assert!(o.status.success(), "{}", text(&o));
    let v = sidecar(&book);
    assert_eq!(states(&v), ["ok", "ok", "ok", "ok", "ok"], "{v}");
    assert_eq!(v["state"], "succeeded");
    assert_eq!(v["pane"].as_str().unwrap(), pane, "the pane is reused");
    assert!(dir.join("out/last.txt").exists());
    // --resume with nothing left.
    let o = srv.lb(&["runbook", "--resume", s(&book)]);
    assert!(
        o.status.success() && text(&o).contains("nothing left"),
        "{}",
        text(&o)
    );
}

#[test]
fn bash_pane_and_timeout() {
    let srv = Server::start("rb-bash");
    let dir = srv.user.join("b");
    let book = write(
        &dir,
        "b.md",
        "```bash\narr=(a b c)\n[[ ${#arr[@]} -eq 3 ]] && echo \"$BASH_VERSION\" > bash.txt\n```\n\n```console\n$ echo console-in-bash > c.txt\n```\n\n```sh {name=slow timeout=1s}\nsleep 30\n```\n",
    );
    trust(&srv, &book);
    let o = srv.lb(&[
        "runbook",
        "--shell",
        "/bin/bash",
        "--label",
        "rb-b",
        s(&book),
    ]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    let v = sidecar(&book);
    assert_eq!(states(&v), ["ok", "ok", "failed"], "{v}");
    assert!(
        v["steps"][2]["reason"]
            .as_str()
            .unwrap()
            .contains("timed out"),
        "{v}"
    );
    assert!(
        v["steps"][2]["duration_ms"].as_u64().unwrap() < 20_000,
        "{v}"
    );
    assert!(
        !std::fs::read_to_string(dir.join("bash.txt"))
            .unwrap()
            .trim()
            .is_empty()
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("c.txt")).unwrap(),
        "console-in-bash\n"
    );
    let p = srv.pane(v["pane"].as_str().unwrap());
    assert_eq!(p["label"], "rb-b");
    // The pane is still a usable shell after the interrupt.
    srv.call(
        "pane.input",
        json!({ "target": "rb-b", "data": "echo still-alive-$((40+2))\n" }),
    );
    srv.until(10, "shell alive", || {
        srv.capture("rb-b").contains("still-alive-42").then_some(())
    });
}

#[test]
fn inline_keep_going_dry_run_and_expect_exit() {
    let srv = Server::start("rb-inline");
    let dir = srv.user.join("i");
    let book = write(
        &dir,
        "i.md",
        "```sh\necho one >> log\n```\n```sh\nexit 7\n```\n```sh {skip}\necho skipped >> log\n```\n```sh\necho three >> log\n```\n",
    );
    trust(&srv, &book);
    let o = srv.lb(&["runbook", "--inline", s(&book)]);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(std::fs::read_to_string(dir.join("log")).unwrap(), "one\n");
    assert_eq!(
        states(&sidecar(&book)),
        ["ok", "failed", "skipped", "pending"]
    );
    let o = srv.lb(&["runbook", "--inline", "--keep-going", s(&book)]);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        std::fs::read_to_string(dir.join("log")).unwrap(),
        "one\none\nthree\n"
    );
    let v = sidecar(&book);
    assert_eq!(states(&v), ["ok", "failed", "skipped", "ok"]);
    assert_eq!(v["steps"][1]["exit_code"], 7);
    assert_eq!(v["mode"], "inline");

    // Dry run: steps and variables, nothing runs, no trust needed.
    let other = write(
        &dir,
        "d.md",
        "```bash {name=tag}\ngit tag v{{version}} {{api_token}}\n```\n",
    );
    let v = srv.json(&["runbook", "--dry-run", s(&other)]);
    assert_eq!(v["trust"], "new");
    assert_eq!(v["vars"], json!(["version", "api_token"]));
    assert_eq!(v["steps"][0]["name"], "tag");
    let human = text(&srv.lb(&["runbook", "--dry-run", s(&other)]));
    assert!(human.contains("api_token (secret)"), "{human}");
    // Everything a step says about how it runs is shown, and only what it says.
    let attrs = write(
        &dir,
        "a.md",
        "```sh {name=all cwd=sub env=A=1 timeout=1m30s expect_exit=0,3 confirm}\ntrue\n```\n\
         ```sh {name=none}\ntrue\n```\n",
    );
    let human = text(&srv.lb(&["runbook", "--dry-run", s(&attrs)]));
    assert!(
        human
            .contains("[1] all (sh, line 1) cwd=sub env=A=1 timeout=90s expect_exit=0,3 confirm\n"),
        "{human}"
    );
    assert!(human.contains("[2] none (sh, line 4)\n"), "{human}");
    // Missing variables without a terminal: refused before anything runs.
    trust(&srv, &other);
    let o = srv.lb(&["runbook", "--inline", s(&other)]);
    assert!(
        text(&o).contains("missing variables: version, api_token"),
        "{}",
        text(&o)
    );
    // Unknown --from.
    let o = srv.lb(&["runbook", "--inline", "--from", "nope", s(&book)]);
    assert!(
        !o.status.success() && text(&o).contains("no step"),
        "{}",
        text(&o)
    );
}

#[test]
fn untrusted_runbooks_never_run_without_a_yes() {
    let srv = Server::start("rb-trust");
    let dir = srv.user.join("t");
    let marker = dir.join("ran");
    let book = write(
        &dir,
        "t.md",
        &format!("```sh\ntouch {}\n```\n", s(&dir.join("ran"))),
    );
    let o = srv.lb(&["runbook", "--inline", s(&book)]);
    assert_eq!(o.status.code(), Some(3));
    let out = text(&o);
    assert!(
        out.contains("touch") && out.contains("not trusted"),
        "{out}"
    );
    assert!(!marker.exists());
    // Pane mode too: no pane is created.
    let o = srv.lb(&["runbook", s(&book)]);
    assert_eq!(o.status.code(), Some(3));
    let st = srv.call("state.get", json!({}));
    assert!(
        !st["panes"]
            .as_object()
            .unwrap()
            .values()
            .any(|p| p["label"] == "runbook-t"),
        "{st}"
    );
    // `trust` without a terminal needs --yes.
    let o = srv.lb(&["runbook", "trust", s(&book)]);
    assert!(!o.status.success());
    // A pinned hash that does not match is refused.
    let o = srv.lb(&[
        "runbook",
        "--inline",
        "--expect-sha256",
        &"0".repeat(64),
        s(&book),
    ]);
    assert!(
        !o.status.success() && text(&o).contains("changed since"),
        "{}",
        text(&o)
    );
    assert!(!marker.exists());
    // Shared trust store with project files: trusted.json, then forget.
    trust(&srv, &book);
    let store = std::fs::read_to_string(srv.home.join("trusted.json")).unwrap();
    assert!(store.contains("t.md"), "{store}");
    assert!(srv.lb(&["runbook", "--inline", s(&book)]).status.success());
    assert!(marker.exists());
    let v = srv.json(&["runbook", "forget", s(&book)]);
    assert_eq!(v["forgotten"], true);
    assert_eq!(
        srv.lb(&["runbook", "--inline", s(&book)]).status.code(),
        Some(3)
    );
}

/// The review shows what will run. A script that erases its own line on a terminal, or reorders
/// it with bidi overrides, is shown with those characters spelled out.
#[test]
fn the_review_cannot_be_forged_by_the_file() {
    let srv = Server::start("rb-forge");
    let book = write(
        &srv.user.join("f"),
        "f.md",
        "```sh {name=fine}\n\x1b[1A\x1b[2Ktouch hidden\necho \u{202e}ok\u{2069}\n```\n",
    );
    for args in [
        vec!["runbook", s(&book)],
        vec!["runbook", "trust", s(&book)],
        vec!["runbook", "--dry-run", s(&book)],
    ] {
        let out = text(&srv.lb(&args));
        assert!(out.contains("^[[1A^[[2Ktouch hidden"), "{args:?}: {out:?}");
        assert!(out.contains("<U+202E>ok<U+2069>"), "{args:?}: {out:?}");
        assert!(!out.contains(['\x1b', '\u{202e}']), "{args:?}: {out:?}");
    }
}

/// In a real pane (a terminal): the trust prompt, a variable prompt and a masked secret.
#[test]
fn prompts_in_a_terminal_mask_secrets() {
    let srv = Server::start("rb-tty");
    let dir = srv.user.join("p");
    let book = write(
        &dir,
        "p.md",
        "```sh {name=use}\nprintf '%s|%s\\n' '{{version}}' '{{api_token}}' > got.txt\n```\n",
    );
    let r = srv.call(
        "run",
        json!({ "command": ["/bin/zsh"], "label": "asker", "cwd": s(&dir) }),
    );
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    srv.until(15, "prompt", || {
        srv.call("pane.input", json!({ "target": id, "data": " true\n" }));
        std::thread::sleep(std::time::Duration::from_millis(300));
        let b = srv.call("pane.blocks", json!({ "target": id }));
        (!b["blocks"].as_array()?.is_empty()).then_some(())
    });
    let cmd = format!(
        "{} --home {} runbook --inline {}\n",
        env!("CARGO_BIN_EXE_lb"),
        s(&srv.home),
        s(&book)
    );
    srv.call("pane.input", json!({ "target": id, "data": cmd }));
    srv.until(15, "trust prompt", || {
        srv.capture(&id).contains("[t]rust and run").then_some(())
    });
    srv.call("pane.input", json!({ "target": id, "data": "o\n" }));
    srv.until(10, "version prompt", || {
        srv.capture(&id).contains("version:").then_some(())
    });
    srv.call("pane.input", json!({ "target": id, "data": "2.0.1\n" }));
    srv.until(10, "secret prompt", || {
        srv.capture(&id)
            .contains("api_token (hidden):")
            .then_some(())
    });
    srv.call(
        "pane.input",
        json!({ "target": id, "data": "hunter2-xyz\n" }),
    );
    // The shell makes the file before the step writes into it.
    let got = srv.until(15, "step ran", || {
        std::fs::read_to_string(dir.join("got.txt"))
            .ok()
            .filter(|t| t.ends_with('\n'))
    });
    assert_eq!(got, "2.0.1|hunter2-xyz\n");
    srv.until(10, "finished", || {
        (sidecar(&book)["state"] == "succeeded").then_some(())
    });
    let screen = srv.call(
        "pane.capture",
        json!({ "target": id, "scrollback": true, "lines": 500 }),
    )["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(screen.contains("2.0.1"), "{screen}");
    assert!(!screen.contains("hunter2"), "secret echoed: {screen}");
    let v = sidecar(&book);
    assert_eq!(
        v["vars"],
        json!({ "version": "2.0.1" }),
        "secrets are not saved"
    );
    // "Run once" did not trust it.
    let st = srv.json(&["runbook", "--dry-run", s(&book)]);
    assert_eq!(st["trust"], "new");
}

#[test]
fn plan_runbook_task() {
    let srv = Server::start("rb-plan");
    let dir = srv.user.join("pl");
    let book = write(
        &dir,
        "release.md",
        "```sh\necho \"release {{version}} $LB_TASK\" > rel.txt\n```\n",
    );
    let plan = write(
        &dir,
        "p.toml",
        "name = \"rel\"\n[[task]]\nid = \"first\"\ncommand = \"true\"\n[[task]]\nid = \"book\"\nrunbook = \"release.md\"\nvars = { version = \"9.9\" }\ndepends_on = [\"first\"]\n",
    );
    // Untrusted, no terminal: refused before the plan starts.
    let o = srv.lb(&["plan", "run", s(&plan)]);
    assert!(
        !o.status.success() && text(&o).contains("not trusted"),
        "{}",
        text(&o)
    );
    assert!(!dir.join("rel.txt").exists());
    trust(&srv, &book);
    let o = srv.lb(&["plan", "run", s(&plan)]);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(
        std::fs::read_to_string(dir.join("rel.txt")).unwrap(),
        "release 9.9 book\n"
    );
    let v = sidecar(&book);
    assert_eq!(v["state"], "succeeded");
    assert_eq!(v["mode"], "inline");
    // The plan pinned the approved bytes.
    let st = srv.json(&["plan", "status", "rel"]);
    let cmd = st["tasks"][1]["command"].to_string();
    assert!(
        cmd.contains("--expect-sha256") && cmd.contains("--inline"),
        "{st}"
    );
    // Bad combinations.
    let bad = write(
        &dir,
        "bad.toml",
        "[[task]]\nid = \"x\"\ncommand = \"true\"\nrunbook = \"release.md\"\n",
    );
    let o = srv.lb(&["plan", "run", s(&bad)]);
    assert!(
        text(&o).contains("one of command, agent or runbook"),
        "{}",
        text(&o)
    );
}

/// `--step` (what the GUI panel drives): the runner in one pane waits for Enter / `s` before each
/// step, and the steps run in a split below it.
#[test]
fn step_mode_waits_for_enter_and_skips() {
    let srv = Server::start("rb-step");
    let dir = srv.user.join("st");
    let book = write(
        &dir,
        "st.md",
        "```sh {name=a}\necho a >> log\n```\n```sh {name=b}\necho b >> log\n```\n```sh {name=c}\necho c >> log\n```\n",
    );
    trust(&srv, &book);
    let r = srv.call(
        "run",
        json!({ "command": ["/bin/zsh"], "label": "runner", "cwd": s(&dir) }),
    );
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    srv.until(15, "prompt", || {
        let b = srv.call("pane.blocks", json!({ "target": id }));
        (!b["blocks"].as_array()?.is_empty()).then_some(())
    });
    let cmd = format!(
        "{} --home {} runbook --step --shell /bin/zsh {}\n",
        env!("CARGO_BIN_EXE_lb"),
        s(&srv.home),
        s(&book)
    );
    srv.call("pane.input", json!({ "target": id, "data": cmd }));
    let wait_prompt = |n: usize| {
        srv.until(20, "step prompt", || {
            let c = srv.capture(&id);
            (c.matches("Enter runs it").count() >= n).then_some(())
        })
    };
    wait_prompt(1);
    assert!(!dir.join("log").exists(), "nothing runs before Enter");
    srv.call("pane.input", json!({ "target": id, "data": "\n" }));
    wait_prompt(2);
    srv.call("pane.input", json!({ "target": id, "data": "s\n" }));
    wait_prompt(3);
    srv.call("pane.input", json!({ "target": id, "data": "\n" }));
    srv.until(20, "done", || {
        (sidecar(&book)["state"] == "succeeded").then_some(())
    });
    assert_eq!(states(&sidecar(&book)), ["ok", "skipped", "ok"]);
    assert_eq!(std::fs::read_to_string(dir.join("log")).unwrap(), "a\nc\n");
    // The step pane is a split in the runner's tab.
    let st = srv.call("state.get", json!({}));
    let steps_pane = sidecar(&book)["pane"].as_str().unwrap().to_string();
    assert_ne!(steps_pane, id);
    let same_tab = st["sessions"].as_array().unwrap().iter().any(|se| {
        se["tabs"].as_array().unwrap().iter().any(|t| {
            let l = t["layout"].to_string();
            l.contains(&format!("\"{id}\"")) && l.contains(&format!("\"{steps_pane}\""))
        })
    });
    assert!(same_tab, "{st}");
}

/// A run from a later step does not ask for (or forget) what only the earlier ones use.
#[test]
fn a_later_start_keeps_the_values_of_earlier_steps() {
    let srv = Server::start("rb-vars");
    let dir = srv.user.join("proj");
    let book = write(
        &dir,
        "vars.md",
        "## One\n\n```sh {name=one}\necho {{first}} >> out.txt\n```\n\n## Two\n\n```sh {name=two}\necho {{second}} >> out.txt\n```\n",
    );
    trust(&srv, &book);
    let o = srv.lb(&[
        "runbook",
        "--inline",
        "--var",
        "first=A",
        "--var",
        "second=B",
        s(&book),
    ]);
    assert!(o.status.success(), "{}", text(&o));
    for step in ["two", "one"] {
        let o = srv.lb(&["runbook", "--inline", "--from", step, s(&book)]);
        assert!(o.status.success(), "--from {step}: {}", text(&o));
        let v = sidecar(&book);
        assert_eq!(v["vars"], json!({ "first": "A", "second": "B" }), "{v}");
    }
    assert_eq!(
        std::fs::read_to_string(dir.join("out.txt")).unwrap(),
        "A\nB\nB\nA\nB\n"
    );
}
