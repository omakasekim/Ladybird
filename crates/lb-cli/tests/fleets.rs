//! `lb fleet` against a real ladybirdd and real git in temp repositories. The agents are scripted
//! stand-ins (`STAND_IN` below), never a real agent CLI.

mod common;
mod orch;

use common::{Mcp, Server, path_str};
use orch::*;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Output;
use std::time::{Duration, Instant};

#[test]
#[ignore]
fn __serve() {
    common::serve_if_asked()
}

/// A stand-in for a coding agent. It reports `working`, runs `$HOME/job/$LB_ATTEMPT` (or
/// `$HOME/job/all`) in its directory, and reports `done`. Every line typed into it afterwards
/// makes it work once more. Resumed with `--continue` it does nothing until a line is typed.
const STAND_IN: &str = r#"#!/bin/bash
work() {
  printf '\033]7711;status=working\007'
  j="$HOME/job/$LB_ATTEMPT"; [ -f "$j" ] || j="$HOME/job/all"
  if [ -f "$j" ]; then . "$j"; fi
  printf '\033]7711;status=done\007'
}
printf 'argv:'; printf ' [%s]' "$@"; printf '\n'
case " $* " in
  *" --continue "*|*" resume "*) printf 'resumed\n\033]7711;status=working\007'; sleep 0.1; printf '\033]7711;status=done\007' ;;
  *) TURN=first; work ;;
esac
while IFS= read -r line; do TURN="$line"; work; done
"#;

struct T {
    srv: Server,
    repo: PathBuf,
    bin: PathBuf,
}

fn setup(name: &str) -> T {
    let srv = Server::start(name);
    let repo = repo(&srv, "레포 with spaces");
    std::fs::create_dir_all(srv.user.join("job")).unwrap();
    let bin = srv.script("stand-in", STAND_IN);
    T { srv, repo, bin }
}

impl T {
    /// What an attempt does (`all`: every one without its own).
    fn job(&self, attempt: &str, script: &str) {
        std::fs::write(self.srv.user.join("job").join(attempt), script).unwrap();
    }
    fn raw(&self, args: &[&str]) -> Output {
        let mut a = vec!["fleet"];
        a.extend_from_slice(args);
        lb_in(&self.srv, &self.repo, &a, &[])
    }
    fn out(&self, args: &[&str]) -> Output {
        let mut a = vec!["--json", "fleet"];
        a.extend_from_slice(args);
        lb_in(&self.srv, &self.repo, &a, &[])
    }
    fn ok(&self, args: &[&str]) -> Value {
        ok_json(&self.out(args), &args.join(" "))
    }
    /// `lb fleet run` with the stand-in for every kind.
    fn run(&self, args: &[&str]) -> Value {
        ok_json(&self.try_run(args), "fleet run")["fleet"].clone()
    }
    fn try_run(&self, args: &[&str]) -> Output {
        let bins: Vec<String> = ["claude", "codex", "gemini"]
            .iter()
            .map(|k| format!("--bin={k}={}", self.bin.display()))
            .collect();
        let mut a = vec!["run"];
        a.extend(bins.iter().map(String::as_str));
        a.extend_from_slice(args);
        self.out(&a)
    }
    fn get(&self, id: &str) -> Value {
        self.srv.call("fleet.get", json!({ "fleet": id }))["fleet"].clone()
    }
    fn until(&self, id: &str, what: &str, f: impl Fn(&Value) -> bool) -> Value {
        let t = Instant::now();
        loop {
            let v = self.get(id);
            if f(&v) {
                return v;
            }
            assert!(t.elapsed() < Duration::from_secs(25), "{what}: {v:#}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    fn finished(&self, id: &str) -> Value {
        self.until(id, "finished", |f| f["state"] == "finished")
    }
    fn git(&self, args: &[&str]) -> String {
        git(&self.srv, &self.repo, args)
    }
    fn branches(&self) -> Vec<String> {
        self.git(&["for-each-ref", "--format=%(refname:short)", "refs/heads"])
            .lines()
            .map(String::from)
            .collect()
    }
    fn worktrees(&self) -> usize {
        self.git(&["worktree", "list"]).lines().count() - 1
    }
}

fn at<'a>(f: &'a Value, id: &str) -> &'a Value {
    f["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == id)
        .unwrap_or_else(|| panic!("no attempt {id} in {f:#}"))
}

fn dir(f: &Value, id: &str) -> PathBuf {
    PathBuf::from(at(f, id)["worktree"]["path"].as_str().unwrap())
}

fn states(f: &Value) -> Vec<&str> {
    f["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["state"].as_str().unwrap())
        .collect()
}

fn fails(out: &Output, needle: &str) {
    assert!(!out.status.success(), "should have failed with {needle:?}");
    assert!(
        stderr(out).contains(needle),
        "{needle:?} in {}",
        stderr(out)
    );
}

const COMMIT: &str = "git add -A && git commit -q -m \"$LB_ATTEMPT did it\"\n";

#[test]
fn one_task_three_agents_compare_pick_clean() {
    let t = setup("fl-main");
    let first_tab = t.srv.call(
        "run",
        json!({ "command": ["sleep", "600"], "label": "mine" }),
    );
    let base = t.git(&["rev-parse", "HEAD"]);
    t.job(
        "claude-1",
        &format!("printf 'one\\ntwo\\n' > parser.rs; echo changed > README; {COMMIT}"),
    );
    // Leaves its work uncommitted, with an untracked file in a new directory.
    t.job(
        "claude-2",
        "mkdir -p src; echo x > 'src/새 파일.rs'; echo two > parser.rs\n",
    );
    t.job("codex-1", &format!("echo nope > other.rs; {COMMIT}"));
    // The main checkout has work of its own that the attempts do not get.
    std::fs::write(t.repo.join("notes"), "tracked\n").unwrap();
    t.git(&["add", "notes"]);
    let prompt = "-- fix the parser\nand $(touch pwned) `it`";
    let f = t.run(&[
        "--agent",
        "claude*2",
        "--agent",
        "codex --model 'x y'",
        "--name",
        "fix",
        "--check",
        "test -f parser.rs || { echo no parser here; exit 3; }",
        "--prompt",
        prompt,
    ]);
    assert_eq!(f["id"], "fix");
    assert_eq!(f["base"], base.as_str());
    assert_eq!(f["into"], "main");
    assert_eq!(f["title"], "-- fix the parser");
    assert!(f["warnings"][0].as_str().unwrap().contains("1 uncommitted"));
    let f = t.finished("fix");
    assert_eq!(states(&f), ["done", "done", "done"]);
    for (id, kind) in [
        ("claude-1", "claude"),
        ("claude-2", "claude"),
        ("codex-1", "codex"),
    ] {
        let a = at(&f, id);
        let d = dir(&f, id);
        assert_eq!(
            d,
            t.repo.join(".ladybird/worktrees").join(format!("fix-{id}"))
        );
        assert_eq!(a["kind"], kind);
        assert_eq!(a["worktree"]["branch"], format!("lb/fix-{id}"));
        let p = t.srv.pane(a["pane"].as_str().unwrap());
        assert_eq!(p["label"], format!("fix.{id}"));
        assert_eq!(p["cwd"], path_str(&d));
        assert_eq!(p["lineage"]["worktree"]["base"], base.as_str());
        assert!(a["elapsed_s"].as_f64().is_some_and(|s| s < 20.0));
        assert!(!d.join("pwned").exists() && !d.join("notes").exists());
        let shown = t.srv.capture(a["pane"].as_str().unwrap());
        assert!(shown.contains("$(touch pwned)"), "{shown}");
    }
    assert_eq!(at(&f, "codex-1")["options"], "--model 'x y'");
    assert_eq!(at(&f, "claude-1")["check"]["state"], "passed");
    let c = &at(&f, "codex-1")["check"];
    assert_eq!(
        (&c["state"], &c["exit_code"]),
        (&json!("failed"), &json!(3))
    );
    assert_eq!(c["tail"], json!(["no parser here"]));
    // Nobody's focus moved: the user's tab is still the active one.
    let st = t.srv.call("state.get", json!({}));
    let s = &st["sessions"][0];
    assert_eq!(s["tabs"].as_array().unwrap().len(), 4);
    assert_eq!(s["active_tab"], s["tabs"][0]["id"]);
    assert_eq!(s["tabs"][0]["layout"]["pane"], first_tab["pane"]["id"]);

    let c = t.ok(&["compare", "fix"])["fleet"].clone();
    let w = |id: &str| at(&c, id)["work"].clone();
    let one = w("claude-1");
    assert_eq!((&one["commits"], &one["files"]), (&json!(1), &json!(2)));
    assert_eq!(
        (&one["insertions"], &one["deletions"]),
        (&json!(3), &json!(1))
    );
    assert_eq!(one["log"][0]["subject"], "claude-1 did it");
    let two = w("claude-2");
    assert_eq!((&two["commits"], &two["files"]), (&json!(0), &json!(2)));
    assert_eq!(two["uncommitted"], 2);
    assert_eq!(
        c["shared"],
        json!([{ "path": "parser.rs", "attempts": ["claude-1", "claude-2"] }])
    );
    let text = String::from_utf8_lossy(&t.raw(&["compare", "--files"]).stdout).into_owned();
    for want in [
        "새 파일.rs",
        "failed (exit 3)",
        "no parser here",
        "+3 -1",
        "claude-1, claude-2",
    ] {
        assert!(text.contains(want), "{want} in {text}");
    }
    // The same worktrees are known to the review and finish commands.
    let r = ok_json(
        &lb_in(&t.srv, &t.repo, &["--json", "review", "fix-claude-2"], &[]),
        "review",
    );
    assert!(r["diff"].as_str().unwrap().contains("새 파일.rs"), "{r}");

    // A dirty main checkout is never touched.
    fails(
        &t.out(&["pick", "fix", "claude-1", "--merge"]),
        "uncommitted changes",
    );
    t.git(&["reset", "-q", "notes"]);
    let v = t.ok(&["pick", "fix", "claude-1", "--merge"]);
    assert_eq!(v["merged"], true);
    assert_eq!(v["fleet"]["picked"], "claude-1");
    assert_eq!(
        t.git(&["log", "-1", "--format=%H"]),
        v["commit"].as_str().unwrap()
    );
    assert_eq!(
        std::fs::read_to_string(t.repo.join("parser.rs")).unwrap(),
        "one\ntwo\n"
    );
    assert!(t.repo.join("notes").exists(), "untracked files stay");
    assert_eq!(t.worktrees(), 3, "even the winner stays until clean");

    // Clean: the merged one goes, the others are named and kept.
    let out = t.out(&["clean", "fix"]);
    assert_eq!(out.status.code(), Some(1));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["removed"][0]["attempt"], "claude-1");
    let why = |i: usize| v["kept"][i]["reason"].as_str().unwrap().to_string();
    assert!(
        why(0).contains("uncommitted") && why(1).contains("not merged"),
        "{v:#}"
    );
    assert_eq!(t.branches(), ["lb/fix-claude-2", "lb/fix-codex-1", "main"]);
    assert!(
        at(&v["fleet"], "claude-2")["pane"].is_string(),
        "its pane is untouched"
    );
    let v = t.ok(&["clean", "fix", "--force"]);
    assert_eq!(v["fleet"]["state"], "cleaned");
    assert_eq!(t.branches(), ["main"]);
    assert_eq!(t.worktrees(), 0);
    // Even forced, everything can be brought back.
    let back = v["removed"][0]["recover"].as_str().unwrap();
    assert_eq!(t.git(&["show", &format!("{back}:src/새 파일.rs")]), "x");
    let back = v["removed"][1]["recover"].as_str().unwrap();
    assert_eq!(t.git(&["show", &format!("{back}:other.rs")]), "nope");
    let st = t.srv.call("state.get", json!({}));
    assert_eq!(
        st["panes"].as_object().unwrap().len(),
        1,
        "only the user's pane"
    );
    assert_eq!(t.ok(&["list"])["fleets"], json!([]));
    assert_eq!(t.ok(&["list", "--all"])["fleets"][0]["id"], "fix");
    let left = std::fs::read_dir(t.srv.home.join("worktrees"))
        .unwrap()
        .count();
    assert_eq!(left, 0, "no records left");
    assert!(!t.srv.home.join("fleets/fix").exists(), "no logs left");
    fails(
        &t.out(&["pick", "fix", "claude-1", "--merge"]),
        "cleaned up",
    );
}

#[test]
fn limits_failures_and_exit_codes() {
    let t = setup("fl-limit");
    // Each notes when it runs; with one at a time they never overlap.
    t.job(
        "all",
        "echo \"+\" >> \"$HOME/order\"; sleep 0.4; echo \"-\" >> \"$HOME/order\"\n",
    );
    let out = t.try_run(&["-a", "claude*3", "-j", "1", "--wait", "go"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let order = std::fs::read_to_string(t.srv.user.join("order")).unwrap();
    assert_eq!(
        order.split_whitespace().collect::<Vec<_>>(),
        ["+", "-"].repeat(3)
    );

    t.job("claude-1", "sleep 300\n");
    t.job("claude-2", "exit 4\n");
    t.job(
        "codex-1",
        "printf '\\033]7711;status=failed;reason=no idea\\007'; read -r x\n",
    );
    let t0 = Instant::now();
    let out = t.try_run(&[
        "-a",
        "claude*2",
        "-a",
        "codex",
        "--timeout",
        "2s",
        "--wait",
        "go",
    ]);
    assert_eq!(out.status.code(), Some(1), "nobody finished the job");
    let out = t.out(&["show", "--wait"]);
    assert_eq!(out.status.code(), Some(1), "the same when asked later");
    t.ok(&["show"]);
    assert!(t0.elapsed() < Duration::from_secs(15));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let f = &v["fleet"];
    assert_eq!(f["id"], "fleet-2", "the name was taken");
    assert_eq!(states(f), ["timed_out", "failed", "failed"]);
    assert_eq!(at(f, "claude-1")["reason"], "stopped after 2 s");
    assert_eq!(at(f, "claude-2")["reason"], "exit 4");
    assert_eq!(at(f, "codex-1")["reason"], "no idea");
    // The pane stays with its output, its process does not.
    let id = at(f, "claude-1")["pane"].as_str().unwrap().to_string();
    t.srv.until(10, "the process is gone", || {
        t.srv.pane(&id)["exit_code"].is_i64().then_some(())
    });
    assert!(t.srv.capture(&id).contains("argv:"));

    // A program that does not exist fails that attempt only, and leaves no worktree behind.
    let bin = "--bin=claude=/nowhere/claude";
    let good = format!("--bin=codex={}", t.bin.display());
    let v = t.ok(&[
        "run", bin, &good, "-a", "claude", "-a", "codex", "--name", "x", "go",
    ]);
    assert_eq!(v["fleet"]["id"], "x");
    let f = t.until("x", "claude failed", |f| {
        at(f, "claude-1")["state"] == "failed"
    });
    let why = at(&f, "claude-1")["reason"].as_str().unwrap();
    assert!(
        why.contains("could not start") || why.contains("exit"),
        "{why}"
    );
}

#[test]
fn checks_time_out_stop_and_run_again_only_for_new_work() {
    let t = setup("fl-check");
    t.job("all", "echo \"$TURN\" >> work.txt\n");
    t.run(&[
        "-a",
        "claude",
        "--check",
        "echo run >> \"$HOME/runs\"; cat work.txt; ! grep -q bad work.txt",
        "go",
    ]);
    let f = t.finished("fleet");
    assert_eq!(at(&f, "claude-1")["check"]["tail"], json!(["first"]));
    let pane = at(&f, "claude-1")["pane"].as_str().unwrap().to_string();
    let runs = || {
        std::fs::read_to_string(t.srv.user.join("runs"))
            .unwrap()
            .lines()
            .count()
    };
    assert_eq!(runs(), 1);
    // Told to go on: it runs again, and so does the check, on the new files.
    let tell = |s: &str| ok_json(&t.srv.lb(&["--json", "send", &pane, s, "--enter"]), "send");
    tell("bad");
    let f = t.until("fleet", "checked again", |f| {
        at(f, "claude-1")["check"]["state"] == "failed"
    });
    assert_eq!(at(&f, "claude-1")["check"]["tail"], json!(["first", "bad"]));
    assert_eq!(runs(), 2);
    // Work that changes nothing is not checked again.
    t.job("all", "sleep 0.2\n");
    tell("nothing");
    t.until("fleet", "working", |f| states(f) == ["running"]);
    t.until("fleet", "done", |f| states(f) == ["done"]);
    assert_eq!(runs(), 2);

    // A time limit for the check, and one that is stopped by hand.
    t.run(&[
        "-a",
        "claude",
        "--check",
        "echo begin; sleep 300",
        "--check-timeout",
        "1s",
        "go",
    ]);
    let f = t.finished("fleet-2");
    let c = &at(&f, "claude-1")["check"];
    assert_eq!(
        (&c["state"], &c["tail"]),
        (&json!("timed_out"), &json!(["begin"]))
    );
    assert_eq!(states(&f), ["done"], "the agent itself did finish");
    t.run(&["-a", "claude", "--check", "sleep 300", "go"]);
    t.until("fleet-3", "checking", |f| states(f) == ["checking"]);
    t.ok(&["stop", "fleet-3"]);
    let f = t.get("fleet-3");
    assert_eq!(states(&f), ["done"]);
    assert_eq!(at(&f, "claude-1")["check"]["state"], "stopped");
    fails(&t.out(&["stop", "fleet-3"]), "nothing is running");
}

/// `kill -9` while one attempt works, one is being checked and one waits for its turn.
#[test]
fn a_killed_server_goes_on_where_it_was() {
    let mut t = setup("fl-kill");
    t.job("claude-1", "echo draft > draft; sleep 300\n");
    t.job("claude-2", "echo two > two\n");
    t.job("claude-3", "echo three > three\n");
    t.run(&[
        "-a",
        "claude*3",
        "-j",
        "2",
        "--check",
        "echo $$ >> \"$HOME/pids\"; [ -f \"$HOME/go\" ] || sleep 300",
        "go",
    ]);
    t.until("fleet", "one of each", |f| {
        states(f) == ["running", "checking", "queued"]
    });
    let pids = t.srv.user.join("pids");
    let old = t.srv.until(10, "the check began", || {
        std::fs::read_to_string(&pids)
            .ok()
            .filter(|s| s.ends_with('\n'))
    });
    let old: u64 = old.trim().parse().unwrap();
    assert!(pid_alive(old));
    std::fs::write(t.srv.user.join("go"), "").unwrap();
    t.srv.crash();
    let f = t.finished("fleet");
    assert_eq!(states(&f), ["interrupted", "done", "done"]);
    assert!(!pid_alive(old), "the check from before was stopped");
    assert_eq!(std::fs::read_to_string(&pids).unwrap().lines().count(), 3);
    for id in ["claude-2", "claude-3"] {
        assert_eq!(at(&f, id)["check"]["state"], "passed", "{f:#}");
    }
    // Nothing lost, nothing twice.
    assert_eq!(t.worktrees(), 3);
    assert_eq!(
        std::fs::read_to_string(dir(&f, "claude-1").join("draft")).unwrap(),
        "draft\n"
    );
    let a = at(&f, "claude-1");
    assert!(
        a["reason"].as_str().unwrap().contains("tell it to go on"),
        "{a}"
    );
    assert!(a["elapsed_s"].is_null(), "nobody saw when it ended");
    // Its own resume command ran, and its screen output alone was not taken for work.
    let pane = a["pane"].as_str().unwrap().to_string();
    t.srv.until(10, "resumed", || {
        (t.srv.pane(&pane)["status"]["state"] == "done").then_some(())
    });
    assert!(t.srv.capture(&pane).contains("resumed"));
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(states(&t.get("fleet"))[0], "interrupted");
    t.job("claude-1", "echo done > final\n");
    ok_json(
        &t.srv.lb(&["--json", "send", &pane, "go on", "--enter"]),
        "send",
    );
    let f = t.until("fleet", "finished after a nudge", |f| {
        states(f) == ["done", "done", "done"] && at(f, "claude-1")["check"]["state"] == "passed"
    });
    assert!(dir(&f, "claude-1").join("final").exists());

    // A plain restart keeps everything as it is.
    t.srv.restart();
    let g = t.get("fleet");
    assert_eq!(states(&g), ["done", "done", "done"]);
    assert_eq!(at(&g, "claude-2")["check"], at(&f, "claude-2")["check"]);
}

/// `kill -9` while git makes the worktrees (a hook makes that take a while), several times.
#[test]
fn a_server_killed_while_starting_makes_no_doubles() {
    let mut t = setup("fl-start");
    use std::os::unix::fs::PermissionsExt;
    let hook = t.repo.join(".git/hooks/post-checkout");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\nsleep 0.5\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    t.job("all", "echo \"$LB_ATTEMPT\" > who\n");
    t.run(&["-a", "claude*3", "go"]);
    for ms in [30, 250, 700, 1200] {
        std::thread::sleep(Duration::from_millis(ms));
        t.srv.crash();
    }
    let f = t.finished("fleet");
    assert_eq!(t.worktrees(), 3, "{f:#}");
    assert_eq!(t.branches().len(), 4);
    for id in ["claude-1", "claude-2", "claude-3"] {
        let a = at(&f, id);
        assert!(a["state"] == "done" || a["state"] == "interrupted", "{a:#}");
        let d = dir(&f, id);
        assert_eq!(
            d.file_name().unwrap().to_str().unwrap(),
            format!("fleet-{id}")
        );
        assert_eq!(
            git(&t.srv, &d, &["branch", "--show-current"]),
            format!("lb/fleet-{id}")
        );
        assert!(d.join("README").exists(), "checked out");
        if a["state"] == "done" {
            assert_eq!(std::fs::read_to_string(d.join("who")).unwrap().trim(), id);
        }
    }
    let panes = t.srv.call("state.get", json!({}));
    let mine = panes["panes"]
        .as_object()
        .unwrap()
        .values()
        .filter(|p| p["lineage"]["worktree"].is_object())
        .count();
    assert_eq!(mine, 3, "one pane each");
}

/// The moment between running the agent and saving its pane, which the test above hits only now
/// and then: the agent wrote something already.
#[test]
fn an_agent_whose_pane_was_never_saved_starts_again() {
    let mut t = setup("fl-unsaved");
    t.job("all", "echo again >> who\n");
    t.run(&["-a", "claude", "--name", "u", "go"]);
    let f = t.finished("u");
    let pane = at(&f, "claude-1")["pane"].as_str().unwrap().to_string();
    t.srv.call("pane.close", json!({ "target": pane }));
    t.srv.kill9();
    let file = t.srv.home.join("fleets/u.json");
    let mut v: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let a = &mut v["attempts"][0];
    assert_eq!(a["began"], true);
    a["state"] = json!("starting");
    a["pane"] = Value::Null;
    std::fs::write(&file, v.to_string()).unwrap();
    t.srv.spawn();
    let f = t.finished("u");
    let a = at(&f, "claude-1");
    assert_eq!(a["state"], "done", "{a:#}");
    let who = std::fs::read_to_string(dir(&f, "claude-1").join("who")).unwrap();
    assert_eq!(who, "again\nagain\n");
}

/// `kill -9` as soon as the fleet's file names the pane: the pane was saved before.
#[test]
fn a_pane_that_the_fleet_names_was_saved() {
    let mut t = setup("fl-named");
    t.job("all", "echo here > who\n");
    for name in ["a", "b", "c"] {
        t.run(&["-a", "claude", "--name", name, "go"]);
        let file = t.srv.home.join(format!("fleets/{name}.json"));
        let end = Instant::now() + Duration::from_secs(20);
        let pane = loop {
            let v = std::fs::read(&file).unwrap_or_default();
            let v: Value = serde_json::from_slice(&v).unwrap_or_default();
            if let Some(p) = v["attempts"][0]["pane"].as_str() {
                break p.to_owned();
            }
            assert!(Instant::now() < end, "no pane yet: {v:#}");
        };
        t.srv.crash();
        let panes = t.srv.call("state.get", json!({}));
        assert!(panes["panes"][&pane].is_object(), "{name}: {pane} is gone");
        let f = t.finished(name);
        assert_eq!(at(&f, "claude-1")["pane"], pane.as_str(), "{f:#}");
    }
}

#[test]
fn conflicts_and_single_files() {
    let t = setup("fl-pick");
    commit_file(&t.srv, &t.repo, "a.txt", "1\n2\n3\n4\n5\n6\n7\n");
    t.job(
        "claude-1",
        &format!("sed -i.bak s/1/one/ a.txt; rm a.txt.bak; echo theirs > README; mkdir -p d; echo n > d/new; {COMMIT} echo later > d/wip\n"),
    );
    t.run(&["-a", "claude", "--name", "p", "go"]);
    let f = t.finished("p");
    // Meanwhile main went on, in the same line of README.
    commit_file(&t.srv, &t.repo, "README", "ours\n");
    let head = t.git(&["rev-parse", "HEAD"]);
    fails(&t.out(&["pick", "p", "1", "--merge"]), "1 uncommitted file");
    assert_eq!(t.git(&["rev-parse", "HEAD"]), head);
    let out = t.out(&["pick", "p", "1", "--merge", "--commit=wip"]);
    assert_eq!(out.status.code(), Some(1));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        v["conflicts"],
        json!([{ "path": "README", "kind": "contents" }])
    );
    assert_eq!(v["left"], false);
    assert_eq!(t.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(t.git(&["status", "--porcelain"]), "");
    let text = String::from_utf8_lossy(&t.raw(&["pick", "p", "1", "--merge"]).stdout).into_owned();
    assert!(
        text.contains("nothing was changed") && text.contains("README"),
        "{text}"
    );

    // Without the file that conflicts it works.
    let v = t.ok(&["pick", "p", "claude-1", "--file", "a.txt", "--file", "d"]);
    assert_eq!(v["merged"], true, "{v}");
    assert_eq!(
        at(&v["fleet"], "claude-1")["merged"]["files"],
        json!(["a.txt", "d"])
    );
    assert_eq!(
        std::fs::read_to_string(t.repo.join("a.txt")).unwrap(),
        "one\n2\n3\n4\n5\n6\n7\n"
    );
    assert!(t.repo.join("d/new").exists() && t.repo.join("d/wip").exists());
    assert_eq!(
        std::fs::read_to_string(t.repo.join("README")).unwrap(),
        "ours\n"
    );
    let v = t.ok(&["pick", "p", "claude-1", "--file", "a.txt"]);
    assert_eq!(v["nothing"], true);
    fails(
        &t.out(&["pick", "p", "1", "--file", "nope"]),
        "did not change",
    );
    fails(
        &t.out(&["pick", "p", "1", "--file", "../x"]),
        "did not change",
    );
    // Only some files were taken: the rest would still be lost.
    let out = t.raw(&["clean", "p"]);
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.contains("only a.txt, d was taken"), "{text}");
    assert!(dir(&f, "claude-1").exists());

    // Resolving by hand, on request.
    let out = t.out(&["pick", "p", "1", "--merge", "--conflicts", "leave"]);
    assert_eq!(out.status.code(), Some(1));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        (&v["left"], &v["undo"]),
        (&json!(true), &json!("git merge --abort"))
    );
    fails(&t.out(&["pick", "p", "1", "--merge"]), "middle of a merge");
    std::fs::write(t.repo.join("README"), "both\n").unwrap();
    t.git(&["commit", "-q", "-a", "--no-edit"]);
    // The fleet notices by itself that everything is merged now.
    let c = t.ok(&["compare", "p"])["fleet"].clone();
    assert_eq!(at(&c, "claude-1")["merged"]["into"], "main");
    assert_eq!(at(&c, "claude-1")["merged"]["files"], json!([]));
    assert_eq!(t.ok(&["clean", "p"])["fleet"]["state"], "cleaned");
}

#[test]
fn what_happens_outside_of_the_fleet_is_noticed() {
    let t = setup("fl-out");
    t.job("all", &format!("echo $LB_ATTEMPT > $LB_ATTEMPT; {COMMIT}"));
    t.run(&["-a", "claude*4", "--name", "o", "go"]);
    let f = t.finished("o");
    // Finished with the older command.
    let v = ok_json(
        &lb_in(
            &t.srv,
            &t.repo,
            &["--json", "agent", "finish", "o-claude-1", "--merge"],
            &[],
        ),
        "agent finish",
    );
    assert_eq!(v["branch_deleted"], true);
    // A directory deleted by hand, and one that is no worktree any more.
    std::fs::remove_dir_all(dir(&f, "claude-2")).unwrap();
    std::fs::remove_file(dir(&f, "claude-3").join(".git")).unwrap();
    let c = t.ok(&["compare", "o"])["fleet"].clone();
    let one = at(&c, "claude-1");
    assert_eq!(
        (&one["merged"]["into"], &one["cleaned"]),
        (&json!("main"), &json!(true))
    );
    let two = &at(&c, "claude-2")["work"];
    assert_eq!(
        (&two["exists"], &two["commits"]),
        (&json!(false), &json!(1))
    );
    assert_eq!(two["list"][0]["path"], "claude-2");
    let three = at(&c, "claude-3")["work"]["error"].as_str().unwrap();
    assert!(three.contains("no longer a git worktree"), "{three}");
    assert_eq!(at(&c, "claude-4")["work"]["commits"], 1);
    // The commits of the deleted directory can still be merged, and nothing broken is deleted.
    assert_eq!(t.ok(&["pick", "o", "claude-2", "--merge"])["merged"], true);
    let out = t.out(&["clean", "o", "--force"]);
    assert_eq!(out.status.code(), Some(1));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["kept"].as_array().unwrap().len(), 1, "{v:#}");
    assert_eq!(v["kept"][0]["attempt"], "claude-3");
    assert!(dir(&f, "claude-3").join("claude-3").exists());

    // An agent that changes the repository's config cannot make the server run a program.
    t.run(&["-a", "claude", "--name", "q", "go"]);
    t.finished("q");
    let pwned = t.srv.user.join("pwned");
    t.git(&[
        "config",
        "core.fsmonitor",
        &format!("touch {}", path_str(&pwned)),
    ]);
    let c = t.ok(&["compare", "q"])["fleet"].clone();
    let e = at(&c, "claude-1")["work"]["error"].as_str().unwrap();
    assert!(e.contains("can run programs"), "{e}");
    fails(&t.out(&["pick", "q", "1", "--merge"]), "can run programs");
    assert!(!pwned.exists());
}

#[test]
fn stop_and_closed_panes() {
    let t = setup("fl-stop");
    t.job("all", "sleep 300\n");
    t.run(&["-a", "claude*4", "-j", "3", "--name", "s", "go"]);
    let f = t.until("s", "three run", |f| {
        states(f) == ["running", "running", "running", "queued"]
    });
    fails(&t.out(&["pick", "s", "1", "--merge"]), "is running");
    fails(&t.out(&["stop", "s", "nobody"]), "has no attempt nobody");
    let kept = t.out(&["clean", "s", "2"]);
    assert_eq!(
        kept.status.code(),
        Some(1),
        "a running attempt is not removed"
    );
    let v = t.ok(&["stop", "s", "2"]);
    assert_eq!(v["stopped"], json!(["claude-2"]));
    let p2 = at(&f, "claude-2")["pane"].as_str().unwrap();
    assert!(
        t.srv.pane(p2)["exit_code"].is_i64(),
        "stopped when the command returns"
    );
    // Its slot goes to the next one.
    t.until("s", "the fourth runs", |f| {
        at(f, "claude-4")["state"] == "running"
    });
    // Closing a pane ends its attempt; undoing that brings it back.
    let p1 = at(&f, "claude-1")["pane"].clone();
    t.srv
        .call("pane.close", json!({ "target": p1, "undo_s": 30 }));
    let g = t.until("s", "closed", |f| at(f, "claude-1")["state"] == "stopped");
    assert_eq!(at(&g, "claude-1")["reason"], "its pane was closed");
    t.srv.call("close.undo", json!({}));
    t.until("s", "back", |f| at(f, "claude-1")["state"] == "running");
    let v = t.ok(&["stop", "s"]);
    assert_eq!(v["stopped"].as_array().unwrap().len(), 3);
    assert_eq!(states(&v["fleet"]), ["stopped"; 4]);
    // Nothing was changed: no force needed.
    assert_eq!(t.ok(&["clean", "s"])["fleet"]["state"], "cleaned");
    assert_eq!((t.worktrees(), t.branches().len()), (0, 1));

    // Force stops first.
    t.job("all", "echo x > x; sleep 300\n");
    t.run(&["-a", "claude", "--name", "u", "go"]);
    t.until("u", "running", |f| states(f) == ["running"]);
    let v = t.ok(&["clean", "u", "--force"]);
    assert_eq!(v["fleet"]["state"], "cleaned", "{v:#}");
}

#[test]
fn requests_that_make_no_sense_start_nothing() {
    let t = setup("fl-bad");
    fails(&t.try_run(&["-a", "claude", " "]), "needs a prompt");
    fails(&t.try_run(&["go"]), "--agent");
    fails(&t.try_run(&["-a", "sh", "go"]), "unknown agent");
    fails(
        &t.try_run(&["-a", "claude*9", "-a", "codex*9", "go"]),
        "1 to 16",
    );
    fails(
        &t.try_run(&["-a", "claude", "--base", "nope", "go"]),
        "nope",
    );
    fails(&t.try_run(&["-a", "claude", "--base=--all", "go"]), "--all");
    fails(
        &t.try_run(&["-a", "claude", "--session", "nope", "go"]),
        "no session",
    );
    fails(
        &t.try_run(&["-a", "claude", "--timeout", "soon", "go"]),
        "--timeout",
    );
    let plain = t.srv.user.join("no repo");
    std::fs::create_dir_all(&plain).unwrap();
    fails(
        &t.try_run(&["-a", "claude", "--cwd", path_str(&plain), "go"]),
        "not inside a git repository",
    );
    fails(&t.out(&["show"]), "there is no fleet");
    fails(&t.out(&["show", "../../etc/passwd"]), "no fleet");
    assert!(!t.srv.home.join("fleets").exists());
    assert_eq!(t.worktrees(), 0);

    // A fleet that cannot be saved does not start.
    std::fs::write(t.srv.home.join("fleets"), "in the way").unwrap();
    fails(&t.try_run(&["-a", "claude", "go"]), "nothing was started");
    assert_eq!((t.worktrees(), t.branches().len()), (0, 1));
    std::fs::remove_file(t.srv.home.join("fleets")).unwrap();

    // Names are made safe, and one that would clash with anything is not used.
    // Where the disk ignores case, so does git's list of branches.
    let taken = if cfg!(target_os = "macos") {
        "lb/A-B-claude-1"
    } else {
        "lb/a-b-claude-1"
    };
    t.git(&["branch", taken]);
    let f = t.run(&[
        "-a",
        "claude",
        "--name",
        "a b/../..",
        "--base",
        "main",
        "go",
    ]);
    assert_eq!(f["id"], "a-b-2");
    let f = t.finished("a-b-2");
    assert_eq!(states(&f), ["done"]);
}

/// Repositories git treats differently: detached, bare, with submodules, a symlinked root.
#[test]
fn unusual_repositories() {
    let t = setup("fl-repos");
    t.job("all", &format!("echo x > x; {COMMIT}"));
    t.git(&["checkout", "-q", "--detach"]);
    let f = t.run(&["-a", "claude", "--name", "det", "go"]);
    assert!(f["warnings"][0].as_str().unwrap().contains("detached HEAD"));
    t.finished("det");
    fails(&t.out(&["pick", "det", "1", "--merge"]), "--into");
    fails(
        &t.out(&["pick", "det", "1", "--merge", "--into", "main"]),
        "detached HEAD",
    );
    t.git(&["switch", "-q", "main"]);
    assert_eq!(t.ok(&["pick", "det", "1", "--merge"])["merged"], true);
    t.ok(&["clean", "det"]);

    let bare = t.srv.user.join("b.git");
    t.git(&["clone", "-q", "--bare", ".", path_str(&bare)]);
    t.run(&[
        "-a",
        "claude",
        "--name",
        "bare",
        "--cwd",
        path_str(&bare),
        "go",
    ]);
    t.finished("bare");
    let c = t.ok(&["compare", "bare"])["fleet"].clone();
    assert_eq!(
        at(&c, "claude-1")["work"]["commits"],
        0,
        "x is in there already: {c:#}"
    );
    fails(&t.out(&["pick", "bare", "1", "--merge"]), "bare repository");
    t.ok(&["clean", "bare", "--force"]);

    let sup = repo(&t.srv, "super");
    git(
        &t.srv,
        &sup,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "--quiet",
            "add",
            path_str(&t.repo),
            "mod",
        ],
    );
    git(&t.srv, &sup, &["commit", "-q", "-m", "sub"]);
    t.job(
        "all",
        &format!("git -c protocol.file.allow=always submodule --quiet update --init; echo y > y; {COMMIT}"),
    );
    let f = t.run(&[
        "-a",
        "claude",
        "--name",
        "sub",
        "--cwd",
        path_str(&sup),
        "go",
    ]);
    assert!(
        f["warnings"][0].as_str().unwrap().contains("submodules"),
        "{f:#}"
    );
    let f = t.finished("sub");
    assert!(dir(&f, "claude-1").join("mod/README").exists());
    assert_eq!(t.ok(&["pick", "sub", "1", "--merge"])["merged"], true);
    assert_eq!(t.ok(&["clean", "sub"])["fleet"]["state"], "cleaned");

    // A committed symlink where the worktrees go.
    let evil = repo(&t.srv, "evil");
    let away = t.srv.user.join("away");
    std::fs::create_dir_all(&away).unwrap();
    std::os::unix::fs::symlink(&away, evil.join(".ladybird")).unwrap();
    fails(
        &t.try_run(&["-a", "claude", "--cwd", path_str(&evil), "go"]),
        "symlink",
    );
    assert_eq!(std::fs::read_dir(&away).unwrap().count(), 0);
}

#[test]
fn a_deleted_worktree_does_not_send_its_agent_home() {
    let mut t = setup("fl-gone");
    t.run(&["-a", "claude*2", "--name", "g", "go"]);
    let f = t.finished("g");
    std::fs::remove_dir_all(dir(&f, "claude-1")).unwrap();
    t.srv.restart();
    let pane = |id: &str| at(&f, id)["pane"].as_str().unwrap().to_string();
    let lost = pane("claude-1");
    let text = t.srv.until(10, "the note", || {
        let c = t.srv.capture(&lost);
        c.contains("is gone").then_some(c)
    });
    assert!(!text.contains("resumed"), "{text}");
    let kept = pane("claude-2");
    t.srv.until(10, "resumed", || {
        t.srv.capture(&kept).contains("resumed").then_some(())
    });
}

#[test]
fn mcp_has_the_same_operations_and_rules() {
    let t = setup("fl-mcp");
    t.job("claude-1", &format!("echo 1 > one; {COMMIT}"));
    let env = git_env(&t.srv);
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    let mut m = Mcp::start(&t.srv, &[], &env);
    let mut n = 0;
    let mut tool = |m: &mut Mcp, name: &str, args: Value| {
        n += 1;
        m.request(
            json!(n),
            "tools/call",
            json!({ "name": name, "_meta": meta, "arguments": args }),
        )
    };
    let r = tool(
        &mut m,
        "fleet_run",
        json!({ "prompt": "go", "name": "m", "cwd": path_str(&t.repo), "check": "true",
                "agents": [{ "kind": "claude", "count": 2, "bin": path_str(&t.bin) }] }),
    );
    assert_eq!(r["result"]["isError"], false, "{r}");
    assert_eq!(r["result"]["structuredContent"]["id"], "m", "{r}");
    t.finished("m");
    let r = tool(&mut m, "fleet_compare", json!({ "fleet": "m" }));
    let f = &r["result"]["structuredContent"];
    assert_eq!(at(f, "claude-1")["work"]["commits"], 1, "{r}");
    let r = tool(
        &mut m,
        "fleet_clean",
        json!({ "fleet": "m", "attempts": ["claude-1"] }),
    );
    let kept = &r["result"]["structuredContent"]["kept"][0]["reason"];
    assert!(kept.as_str().unwrap().contains("not merged"), "{r}");
    assert_eq!(r["result"]["isError"], true, "{r}");
    let r = tool(
        &mut m,
        "fleet_pick",
        json!({ "fleet": "m", "attempt": "claude-1", "merge": true }),
    );
    assert_eq!(r["result"]["structuredContent"]["merged"], true, "{r}");
    assert!(t.repo.join("one").exists());
    let r = tool(&mut m, "fleet_stop", json!({ "fleet": "m" }));
    assert_eq!(r["result"]["isError"], true, "nothing runs: {r}");
    let r = tool(&mut m, "fleet_clean", json!({ "fleet": "m" }));
    assert_eq!(r["result"]["structuredContent"]["state"], "cleaned", "{r}");
    assert!(m.finish().success());

    let mut ro = Mcp::start(&t.srv, &["--read-only"], &env);
    let r = tool(&mut ro, "fleet_list", json!({ "all": true }));
    assert_eq!(
        r["result"]["structuredContent"]["fleets"][0]["id"], "m",
        "{r}"
    );
    for name in ["fleet_run", "fleet_pick", "fleet_stop", "fleet_clean"] {
        let r = tool(&mut ro, name, json!({}));
        assert_eq!(r["error"]["code"], -32602, "{name}: {r}");
    }
    assert!(ro.finish().success());
}

/// Every `fleet.*` method is listed, and none is open to somebody with a share token.
#[test]
fn methods_are_listed_and_owner_only() {
    let t = setup("fl-api");
    let api = t.srv.call("api.list", json!({}));
    let names: Vec<&str> = api["methods"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["name"].as_str())
        .filter(|m| m.starts_with("fleet."))
        .collect();
    assert_eq!(
        names,
        [
            "fleet.run",
            "fleet.list",
            "fleet.get",
            "fleet.compare",
            "fleet.diff",
            "fleet.pick",
            "fleet.stop",
            "fleet.clean"
        ]
    );
    for m in api["methods"].as_array().unwrap() {
        assert!(
            !m["params"].is_null(),
            "{m} has parameters that are not JSON"
        );
    }
    let pane = t.srv.call("run", json!({ "command": ["sleep", "600"] }))["pane"]["id"].clone();
    let share = t.srv.call("share.create", json!({ "pane": pane }));
    let token = share["token"].as_str().unwrap();
    let port = std::fs::read(t.srv.home.join("server.json")).unwrap();
    let port = serde_json::from_slice::<Value>(&port).unwrap()["port"]
        .as_u64()
        .unwrap();
    let out = t
        .srv
        .lb_cmd()
        .args([
            "--server",
            &format!("ws://127.0.0.1:{port}/ws"),
            "--token",
            token,
        ])
        .args(["call", "fleet.list", "{}"])
        .output()
        .unwrap();
    fails(&out, "share token cannot call fleet.list");
    let out = over_ws(&t, token)
        .args(["call", "fleet.diff", r#"{"attempt":"1"}"#])
        .output()
        .unwrap();
    fails(&out, "share token cannot call fleet.diff");
}

/// `lb` as another machine would call this server.
fn over_ws(t: &T, token: &str) -> std::process::Command {
    let v = std::fs::read(t.srv.home.join("server.json")).unwrap();
    let port = serde_json::from_slice::<Value>(&v).unwrap()["port"]
        .as_u64()
        .unwrap();
    let mut c = t.srv.lb_cmd();
    c.args([
        "--server",
        &format!("ws://127.0.0.1:{port}/ws"),
        "--token",
        token,
    ]);
    c
}

/// The work of an attempt is read through the server: its worktree may be on another machine.
#[test]
fn a_diff_comes_from_the_server() {
    let t = setup("fl-diff");
    commit_file(&t.srv, &t.repo, "a.txt", "1\n2\n3\n4\n5\n6\n7\n8\n9\n");
    commit_file(&t.srv, &t.repo, "old.txt", "a\nb\nc\nd\n");
    t.job(
        "claude-1",
        &format!(
            "sed -i.bak s/5/five/ a.txt; rm a.txt.bak; git mv old.txt new.txt; {COMMIT}\
             printf 'x\\033[2J\\n' > '새 파일'; printf 'later\\n' >> a.txt\n"
        ),
    );
    t.job("codex-1", "sleep 30\n");
    t.run(&["-a", "claude", "-a", "codex", "--name", "d", "go"]);
    t.until("d", "claude is done and codex works", |f| {
        at(f, "claude-1")["state"] == "done" && at(f, "codex-1")["state"] == "running"
    });
    let diff = |p: Value| t.srv.call("fleet.diff", p);
    let v = diff(json!({ "fleet": "d", "attempt": "claude-1" }));
    let s = v["diff"].as_str().unwrap();
    assert_eq!(v["attempt"], "claude-1");
    assert_eq!(
        (&v["truncated"], &v["bytes"]),
        (&json!(false), &json!(s.len()))
    );
    for l in [
        "-5\n+five\n",
        "+later\n",
        "rename to new.txt\n",
        "+++ b/새 파일\t\n@@ -0,0 +1 @@\n+x\u{1b}[2J\n",
    ] {
        assert!(s.contains(l), "{l:?} in {s:?}");
    }
    // The same files that compare counts.
    let c = t.ok(&["compare", "d"])["fleet"].clone();
    assert_eq!(
        at(&c, "claude-1")["work"]["files"],
        s.matches("diff --git ").count()
    );
    // What the window's own tests are fed with: real answers, without this machine's paths.
    if let Some(out) = std::env::var_os("LB_WRITE_FIXTURES") {
        let all = json!({ "compare": { "fleet": c }, "diff": v }).to_string();
        let all = all.replace(t.srv.user.to_str().unwrap(), "/home/me");
        std::fs::write(out, all.replace("/private/home/me", "/home/me")).unwrap();
    }
    // One file, whole.
    let v = diff(json!({ "attempt": "1", "files": ["a.txt"], "context": 1000 }));
    let s = v["diff"].as_str().unwrap();
    assert!(
        s.contains("@@ -1,9 +1,10 @@") && !s.contains("new.txt"),
        "{s}"
    );
    let v = diff(json!({ "attempt": "1", "max_bytes": 200 }));
    assert_eq!(v["truncated"], true);
    assert!(v["diff"].as_str().unwrap().ends_with("bytes in all)\n"));
    // While it runs there is a diff too, and nothing in it yet.
    assert_eq!(diff(json!({ "attempt": "codex-1" }))["diff"], "");

    let refused = |p: Value, why: &str| {
        let p = p.to_string();
        fails(
            &lb_in(&t.srv, &t.repo, &["call", "fleet.diff", &p], &[]),
            why,
        );
    };
    refused(json!({}), "missing `attempt`");
    refused(json!({ "attempt": "9" }), "no attempt 9");
    for f in ["../README", "/etc/passwd", "a/../../b", ""] {
        refused(json!({ "attempt": "1", "files": [f] }), "not a path inside");
    }
    refused(json!({ "attempt": "1", "context": -1 }), "context must be");
    refused(
        json!({ "attempt": "1", "max_bytes": 1u64 << 40 }),
        "max_bytes must be",
    );

    // `lb fleet pick` with `--server` prints it, harmless for the terminal.
    let info = std::fs::read(t.srv.home.join("server.json")).unwrap();
    let info: Value = serde_json::from_slice(&info).unwrap();
    let out = over_ws(&t, info["token"].as_str().unwrap())
        .args(["fleet", "pick", "d", "claude-1"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("+five\n") && text.contains("+x^[[2J\n"),
        "{text}"
    );
    assert!(!text.contains('\u{1b}'), "{text:?}");

    // The directory was deleted by hand: the commits are still there.
    std::fs::remove_dir_all(dir(&t.get("d"), "claude-1")).unwrap();
    let v = diff(json!({ "attempt": "claude-1" }));
    let s = v["diff"].as_str().unwrap();
    assert!(s.contains("+five\n") && !s.contains("later"), "{s}");
    t.ok(&["stop", "d"]);
    t.ok(&["clean", "d", "--force"]);
    refused(
        json!({ "fleet": "d", "attempt": "claude-1" }),
        "was cleaned up",
    );
}

/// An agent can write to the repository's config. A program it names there is not run because
/// somebody looks at its work, takes it or cleans up.
#[test]
fn a_program_in_the_repositorys_config_is_not_run() {
    let t = setup("fl-config");
    let ran = t.srv.user.join("ran");
    let evil = t
        .srv
        .script("evil", &format!("#!/bin/sh\ntouch '{}'\n", path_str(&ran)));
    t.job(
        "all",
        &format!(
            "echo x > x; {COMMIT}git config core.fsmonitor '{}'\n",
            path_str(&evil)
        ),
    );
    t.run(&["-a", "claude", "--name", "c", "go"]);
    t.finished("c");
    let c = t.ok(&["compare", "c"])["fleet"].clone();
    let why = at(&c, "claude-1")["work"]["error"].as_str().unwrap();
    assert!(why.contains("git config"), "{why}");
    fails(&t.out(&["pick", "c", "1", "--merge"]), "git config");
    let p = r#"{"attempt":"1"}"#;
    fails(
        &lb_in(&t.srv, &t.repo, &["call", "fleet.diff", p], &[]),
        "git config",
    );
    let _ = t.out(&["clean", "c", "--force"]);
    assert!(!ran.exists(), "somebody else's program ran");
}

/// Files whose conflicts the user resolves count as merged once they are committed, and only then.
#[test]
fn files_resolved_by_hand_count_as_merged() {
    let t = setup("fl-hand");
    commit_file(&t.srv, &t.repo, "a.txt", "1\n");
    commit_file(&t.srv, &t.repo, "b.txt", "1\n");
    t.job(
        "all",
        &format!("echo $LB_ATTEMPT > a.txt; echo $LB_ATTEMPT > b.txt; {COMMIT}"),
    );
    t.run(&["-a", "claude*2", "--name", "h", "go"]);
    t.finished("h");
    commit_file(&t.srv, &t.repo, "a.txt", "ours\n");
    commit_file(&t.srv, &t.repo, "b.txt", "ours\n");
    let leave = |file: &str| {
        let out = t.out(&["pick", "h", "1", "--file", file, "--conflicts", "leave"]);
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["left"], true, "{v}");
    };
    let merged = || {
        let v = t.srv.call("fleet.get", json!({ "fleet": "h" }));
        at(&v["fleet"], "claude-1")["merged"].clone()
    };

    // Given up: nothing was merged, whatever the user commits afterwards.
    leave("a.txt");
    assert_eq!(merged(), Value::Null, "still being resolved");
    t.git(&["cherry-pick", "--abort"]);
    commit_file(&t.srv, &t.repo, "a.txt", "ours again\n");
    assert_eq!(merged(), Value::Null);

    // Finished with `git commit`, under another message, and changed again after that.
    leave("a.txt");
    std::fs::write(t.repo.join("a.txt"), "both\n").unwrap();
    t.git(&["add", "a.txt"]);
    t.git(&["commit", "-q", "-m", "mine"]);
    t.git(&["commit", "-q", "--amend", "-m", "mine, better"]);
    let head = t.git(&["rev-parse", "HEAD"]);
    commit_file(&t.srv, &t.repo, "c.txt", "later\n");
    let m = merged();
    assert_eq!(
        (&m["files"], &m["into"]),
        (&json!(["a.txt"]), &json!("main"))
    );
    assert_eq!(m["commit"], head.trim());
    // The other file is not merged yet.
    let out = t.raw(&["clean", "h", "claude-1"]);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.contains("only a.txt was taken"), "{text}");

    // Finished with `--continue`, and noticed by clean itself. Now everything was taken.
    leave("b.txt");
    std::fs::write(t.repo.join("b.txt"), "both\n").unwrap();
    t.git(&["add", "b.txt"]);
    t.git(&["-c", "core.editor=true", "cherry-pick", "--continue"]);
    let v = t.ok(&["clean", "h", "claude-1"]);
    assert_eq!(v["removed"][0]["attempt"], "claude-1", "{v}");
    assert!(v["removed"][0]["recover"].is_string(), "{v}");
    assert_eq!(
        at(&v["fleet"], "claude-1")["merged"]["files"],
        json!(["a.txt", "b.txt"])
    );
    // Work that came after the files were taken is not lost.
    let two = dir(&v["fleet"], "claude-2");
    t.git(&["checkout", "-q", "HEAD"]);
    for f in ["a.txt", "b.txt"] {
        let out = t.out(&["pick", "h", "2", "--file", f, "--conflicts", "leave"]);
        assert_eq!(out.status.code(), Some(1));
        std::fs::write(t.repo.join(f), "all three\n").unwrap();
        t.git(&["add", f]);
        t.git(&["-c", "core.editor=true", "cherry-pick", "--continue"]);
    }
    commit_file(&t.srv, &two, "a.txt", "more\n");
    let out = t.raw(&["clean", "h", "claude-2"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(two.exists());
}

/// Only what the commit really contains counts: what the user left out is on the branch alone.
#[test]
fn files_left_out_of_a_resolved_pick_are_not_taken() {
    let t = setup("fl-part");
    let names = ["a.txt", "b.txt", "c.txt"];
    for f in names {
        commit_file(&t.srv, &t.repo, f, "1\n");
    }
    commit_file(&t.srv, &t.repo, "old.txt", "a\nb\nc\nd\n");
    t.job(
        "all",
        &format!(
            "for f in a b c; do echo $LB_ATTEMPT > $f.txt; done; \
             [ $LB_ATTEMPT = claude-3 ] && git mv old.txt new.txt; {COMMIT}"
        ),
    );
    t.run(&["-a", "claude*3", "--name", "p", "go"]);
    t.finished("p");
    for f in names {
        commit_file(&t.srv, &t.repo, f, "ours\n");
    }
    let leave = |n: &str, files: &[&str]| {
        let mut args = vec!["pick", "p", n, "--conflicts", "leave"];
        for f in files {
            args.extend(["--file", f]);
        }
        let out = t.out(&args);
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["left"], true, "{v}");
    };
    let get = |n: &str| {
        let v = t.srv.call("fleet.get", json!({ "fleet": "p" }));
        at(&v["fleet"], n).clone()
    };
    let keeps = |n: &str| {
        let a = get(n);
        let branch = a["worktree"]["branch"].as_str().unwrap().to_string();
        let tip = t.git(&["rev-parse", &branch]);
        let out = t.raw(&["clean", "p", n]);
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(out.status.code(), Some(1), "{text}");
        assert!(text.contains("only a.txt"), "{text}");
        assert_eq!(
            t.git(&["rev-parse", &branch]),
            tip,
            "the branch is still there"
        );
        assert!(dir(&json!({ "attempts": [a] }), n).exists());
        text
    };

    // One merged, one resolved to what was there, one not staged and put back.
    leave("1", &names);
    std::fs::write(t.repo.join("a.txt"), "both\n").unwrap();
    std::fs::write(t.repo.join("b.txt"), "ours\n").unwrap();
    t.git(&["add", "a.txt", "b.txt"]);
    t.git(&["reset", "-q", "HEAD", "--", "c.txt"]);
    t.git(&["commit", "-q", "-m", "a only"]);
    assert_eq!(get("claude-1")["merged"]["files"], json!(["a.txt"]));
    t.git(&["checkout", "-q", "--", "c.txt"]);
    let text = keeps("claude-1");
    assert!(!text.contains("b.txt") && !text.contains("c.txt"), "{text}");

    // A renamed file goes by both names: without the new one it was not taken.
    leave("3", &["a.txt", "old.txt"]);
    std::fs::write(t.repo.join("a.txt"), "three\n").unwrap();
    t.git(&["add", "a.txt"]);
    t.git(&["rm", "-q", "--cached", "new.txt"]);
    t.git(&["commit", "-q", "-m", "no new.txt"]);
    assert_eq!(get("claude-3")["merged"]["files"], json!(["a.txt"]));
    std::fs::remove_file(t.repo.join("new.txt")).unwrap();
    keeps("claude-3");

    // All three taken: clean needs no force, and names the commit the branch was at.
    leave("2", &names);
    for f in names {
        std::fs::write(t.repo.join(f), "all\n").unwrap();
        t.git(&["add", f]);
    }
    t.git(&["-c", "core.editor=true", "cherry-pick", "--continue"]);
    assert_eq!(get("claude-2")["merged"]["files"], json!(names));
    let branch = get("claude-2")["worktree"]["branch"]
        .as_str()
        .unwrap()
        .to_string();
    let tip = t.git(&["rev-parse", &branch]).trim().to_string();
    let out = t.raw(&["clean", "p", "claude-2"]);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success(), "{text}");
    assert!(text.contains(&format!("branch NAME {tip}")), "{text}");
    // It can be brought back as it says.
    t.git(&["branch", "back", &tip]);
    assert_eq!(t.git(&["show", "back:c.txt"]).trim(), "claude-2");
}

/// What the panel of the window sends (`lb-gui/src/app/fleet.rs`, `requests_say_what_was_asked_for`),
/// and what it tells the user to run afterwards.
#[test]
fn requests_of_the_window_pick_files_and_leave_conflicts() {
    let t = setup("fl-window");
    commit_file(&t.srv, &t.repo, "a.txt", "1\n");
    commit_file(&t.srv, &t.repo, "old.txt", "a\nb\nc\nd\n");
    t.job(
        "claude-1",
        &format!("echo one > a.txt; git mv old.txt new.txt; {COMMIT} echo x > rest.txt\n"),
    );
    t.run(&["-a", "claude", "--name", "w", "go"]);
    t.until("w", "it is done", |f| at(f, "claude-1")["state"] == "done");
    let pick = |more: Value| {
        let mut p = json!({ "fleet": "w", "attempt": "claude-1", "commit": "" });
        for (k, v) in more.as_object().unwrap() {
            p[k] = v.clone();
        }
        t.srv.call("fleet.pick", p)
    };
    // A renamed file goes by both of its names, as one commit.
    let v = pick(json!({ "files": ["old.txt", "new.txt"] }));
    assert_eq!(v["merged"], true, "{v}");
    let changed = ["show", "--name-status", "--format=", "-M", "HEAD"];
    assert_eq!(git(&t.srv, &t.repo, &changed), "R100\told.txt\tnew.txt");

    commit_file(&t.srv, &t.repo, "a.txt", "uno\n");
    let head = git(&t.srv, &t.repo, &["rev-parse", "HEAD"]);
    let repo = t.repo.to_str().unwrap();
    for (what, abort) in [
        (json!({ "files": ["a.txt"] }), "cherry-pick"),
        (json!({ "merge": true }), "merge"),
    ] {
        let v = pick(what.clone());
        assert_eq!((&v["merged"], &v["left"]), (&json!(false), &json!(false)));
        assert_eq!(v["conflicts"][0]["path"], "a.txt", "{v}");
        assert_eq!(v["fleet"]["repo"], repo);
        assert_eq!(git(&t.srv, &t.repo, &["status", "--porcelain", "-uno"]), "");
        let mut leave = what;
        leave["conflicts"] = json!("leave");
        assert_eq!(pick(leave)["left"], true);
        assert_eq!(
            git(&t.srv, &t.repo, &["diff", "--name-only", "--diff-filter=U"]),
            "a.txt"
        );
        git(&t.srv, &t.repo, &[abort, "--abort"]);
        assert_eq!(git(&t.srv, &t.repo, &["rev-parse", "HEAD"]), head);
        assert_eq!(git(&t.srv, &t.repo, &["status", "--porcelain", "-uno"]), "");
    }
    // The review's Discard.
    let p = json!({ "fleet": "w", "attempts": ["claude-1"], "force": true });
    let v = t.srv.call("fleet.clean", p);
    let id = v["removed"][0]["recover"].as_str().unwrap();
    assert!(id.len() >= 7 && id.bytes().all(|b| b.is_ascii_hexdigit()));
    git(&t.srv, &t.repo, &["branch", "claude-1", id]);
}
