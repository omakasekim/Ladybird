//! `lb import herdr` with a real ladybirdd. A script answers as herdr's command does, with the
//! snapshots recorded from a real one, and scripts called like the agents write down how they were
//! started. The last test asks a real herdr of its own.
//!
//! Every process here gets an environment of its own, so that neither the herdr nor the agents of
//! whoever runs the tests can be reached.
#![cfg(unix)]

mod common;

use common::Server;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

#[test]
#[ignore]
fn __serve() {
    common::serve_if_asked()
}

const ONE: &str = include_str!("fixtures/herdr/one.json");
const WORK: &str = include_str!("fixtures/herdr/work.json");
const CLAUDES: &str = "0b5c7a52-3d1e-4c5f-9a77-0d6b1c9e2f11";
const CODEXS: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";

/// herdr's command: every question is written down and answered with a file.
const HERDR: &str = r#"#!/bin/sh
dir=$HOME/herdr
echo "$*" >> "$dir/calls"
[ "$1" = --session ] && shift 2
case "$*" in
    "api snapshot") file=snapshot ;;
    "session list --json") file=sessions ;;
    "pane process-info --pane "*) file=front-$(echo "$4" | tr : -); [ -f "$dir/$file" ] || file=front ;;
    "pane layout --pane "*) file=layout-$(echo "$4" | tr : -) ;;
    *) file=unknown-question ;;
esac
if [ -f "$dir/$file" ]; then cat "$dir/$file"; exit 0; fi
echo '{"id":"x","error":{"code":"server_not_running","message":"no herdr server is running"}}' >&2
exit 1
"#;

/// An agent: writes down how and where it was started, and waits.
const AGENT: &str = r#"#!/bin/sh
echo "$(basename "$0")|$*|$PWD" >> "$HOME/started"
echo "a stand-in"
exec sleep 600
"#;

/// zsh, or bash where there is none: both say when they are at their prompt.
fn shell() -> &'static str {
    ["/bin/zsh", "/usr/bin/zsh"]
        .into_iter()
        .find(|s| Path::new(s).exists())
        .unwrap_or("/bin/bash")
}

struct Said {
    code: i32,
    out: String,
    err: String,
}

impl Said {
    fn json(&self) -> Value {
        serde_json::from_str(&self.out)
            .unwrap_or_else(|e| panic!("no JSON ({e}): {}{}", self.out, self.err))
    }

    #[track_caller]
    fn has(&self, code: i32, texts: &[&str]) {
        let all = format!("{}{}", self.out, self.err);
        assert_eq!(self.code, code, "{all}");
        for t in texts {
            assert!(all.contains(t), "missing {t:?} in:\n{all}");
        }
    }
}

/// A Ladybird, and the home of a user with folders, agents and herdr.
struct Stage {
    srv: Server,
}

impl Stage {
    /// Without a running server.
    fn quiet(name: &str) -> Stage {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let home = PathBuf::from(format!("/tmp/lbi-{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let user = home.join("user");
        for d in [
            "bin",
            "herdr",
            "notes",
            "code/api/web",
            "code/api-fix-login",
            "code/shop front",
            "문서/보고서",
        ] {
            std::fs::create_dir_all(user.join(d)).unwrap();
        }
        // The shells find the scripts and nothing of whoever runs the tests. The prompt is `% `.
        // They end after the server; a history written then would keep the folder.
        let first = "PATH=$HOME/bin:/usr/bin:/bin\nunset HISTFILE\n";
        for (rc, prompt) in [
            (".zprofile", "%% "),
            (".zshrc", "%% "),
            (".bash_profile", "% "),
            (".bashrc", "% "),
        ] {
            std::fs::write(user.join(rc), format!("{first}PS1='{prompt}'\n")).unwrap();
        }
        let s = Stage {
            srv: Server {
                child: None,
                home,
                user,
                bins: None,
            },
        };
        s.srv.script("herdr", HERDR);
        for a in ["claude", "codex", "gemini"] {
            s.srv.script(a, AGENT);
        }
        s.answer("sessions", &sessions(true));
        s.answer("front", &front("zsh"));
        s
    }

    fn new(name: &str) -> Stage {
        let mut s = Stage::quiet(name);
        s.serve();
        s
    }

    fn env(&self, c: &mut Command) {
        c.env_clear()
            .env("HOME", &self.srv.user)
            .env("PATH", format!("{}/bin:/usr/bin:/bin", self.user()))
            .env("SHELL", shell())
            .env("LANG", "en_US.UTF-8")
            .env("NO_COLOR", "1")
            .env("LADYBIRD_NO_OSASCRIPT", "1");
    }

    fn serve(&mut self) {
        let _ = std::fs::remove_file(self.srv.home.join("server.json"));
        let mut c = Command::new(std::env::current_exe().unwrap());
        self.env(&mut c);
        c.args(["--exact", "__serve", "--ignored", "--nocapture"])
            .arg("--test-threads=1")
            .env("LB_TEST_SERVE_HOME", &self.srv.home)
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        self.srv.child = Some(c.spawn().unwrap());
        self.srv.until(30, "the server", || {
            let there = |f: &str| self.srv.home.join(f).exists();
            (there("server.json") && there("ladybird.sock")).then_some(())
        });
    }

    fn user(&self) -> &str {
        self.srv.user.to_str().unwrap()
    }

    fn lb_in(&self, args: &[&str], input: &str) -> Said {
        let mut c = self.srv.lb_cmd();
        self.env(&mut c);
        let mut child = c
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A command that does not read may be gone already.
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        let o = child.wait_with_output().unwrap();
        Said {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8(o.stdout).unwrap(),
            err: String::from_utf8(o.stderr).unwrap(),
        }
    }

    fn lb(&self, args: &[&str]) -> Said {
        self.lb_in(args, "")
    }

    fn call(&self, method: &str, p: Value) -> Value {
        let said = self.lb(&["--json", "call", method, &p.to_string()]);
        assert_eq!(said.code, 0, "{}{}", said.out, said.err);
        said.json()
    }

    fn state(&self) -> Value {
        self.call("state.get", json!({}))
    }

    /// The session a command without one means: the last that was shown.
    fn shown(&self) -> String {
        let doc = self.call("session.export", json!({ "scrollback": false }));
        doc["session"]["name"].as_str().unwrap().to_string()
    }

    fn text(&self, pane: &str) -> String {
        let r = self.call(
            "pane.capture",
            json!({ "target": pane, "scrollback": true }),
        );
        r["text"].as_str().unwrap().to_string()
    }

    /// What the script answers with.
    fn answer(&self, file: &str, v: &Value) {
        std::fs::write(self.srv.user.join("herdr").join(file), v.to_string()).unwrap();
    }

    /// The recorded snapshot, with folders that are there.
    fn snapshot(&self, recorded: &str) -> Value {
        serde_json::from_str(&recorded.replace("/Users/demo", self.user())).unwrap()
    }

    /// The snapshot `WORK`, but the codex whose conversation is not known has a folder of its own.
    /// Beside the other one it could be at work on that one's.
    fn apart(&self) -> Value {
        let mut v = self.snapshot(WORK);
        let p4 = &mut v["result"]["snapshot"]["panes"][3];
        assert_eq!(p4["pane_id"], "w1:p4");
        for k in ["cwd", "foreground_cwd"] {
            p4[k] = json!(self.srv.user.join("code/api/web"));
        }
        v
    }

    fn file(&self, v: &Value) -> String {
        let f = self.srv.user.join("saved.json");
        std::fs::write(&f, v.to_string()).unwrap();
        f.to_str().unwrap().to_string()
    }

    /// How the agents were started: `name|arguments|folder below the home folder`.
    fn started(&self) -> Vec<String> {
        let all = std::fs::read_to_string(self.srv.user.join("started")).unwrap_or_default();
        let user = std::fs::canonicalize(&self.srv.user).unwrap();
        let mut out: Vec<String> = all
            .lines()
            .map(|l| {
                l.replace(&format!("{}/", user.display()), "")
                    .replace(&format!("{}/", self.user()), "")
            })
            .collect();
        out.sort();
        out
    }

    fn wait_started(&self, n: usize) -> Vec<String> {
        self.srv.until(30, "the agents", || {
            Some(self.started()).filter(|s| s.len() >= n)
        })
    }

    /// The panes of an import, from the ids of herdr to those here.
    fn made(&self, said: &Value) -> HashMap<String, String> {
        let mut out = HashMap::new();
        for w in said["workspaces"].as_array().unwrap() {
            for t in w["tabs"].as_array().unwrap() {
                for p in t["panes"].as_array().unwrap() {
                    if let Some(new) = p["pane"].as_str() {
                        out.insert(p["id"].as_str().unwrap().to_string(), new.to_string());
                    }
                }
            }
        }
        out
    }
}

fn sessions(running: bool) -> Value {
    json!({ "sessions": [{
        "default": true, "name": "default", "running": running,
        "session_dir": "/x", "socket_path": "/x/herdr.sock",
    }] })
}

fn front(name: &str) -> Value {
    // The shell of the pane, or a program in it.
    let shell = if name == "zsh" { 7 } else { 5 };
    json!({ "result": { "process_info": {
        "foreground_process_group_id": 7, "shell_pid": shell, "pane_id": "x",
        "foreground_processes": [{
            "name": name, "pid": 7, "argv": [name, "--token", "s3cret"], "cmdline": "x s3cret",
        }],
    } } })
}

/// `row(60 w1:p1, …)` with herdr's ids: a layout of Ladybird, shares in percent.
fn drawn(node: &Value, made: &HashMap<String, String>) -> String {
    if let Some(p) = node["pane"].as_str() {
        let old = made.iter().find(|(_, new)| *new == p);
        return old.map_or_else(|| p.to_string(), |(old, _)| old.clone());
    }
    let parts: Vec<String> = node["children"]
        .as_array()
        .unwrap()
        .iter()
        .zip(node["ratios"].as_array().unwrap())
        .map(|(c, r)| {
            let share = (r.as_f64().unwrap() * 1000.0).round() / 10.0;
            format!("{share} {}", drawn(c, made))
        })
        .collect();
    format!("{}({})", node["split"].as_str().unwrap(), parts.join(", "))
}

fn same_folder(a: &str, b: &Path) -> bool {
    std::fs::canonicalize(a).unwrap() == std::fs::canonicalize(b).unwrap()
}

const W1: &str = "row(60 w1:p1, 40 column(30 w1:p2, 70 w1:p3))";
const W2: &str = "row(25 w2:p1, 52.5 column(50 w2:p2, 50 row(50 w2:p4, 50 w2:p5)), 22.5 w2:p3)";

/// Whether the made sessions are those of the snapshot `WORK`.
fn check_work(s: &Stage, made: &HashMap<String, String>) {
    let st = s.state();
    let sessions = st["sessions"].as_array().unwrap();
    let names: Vec<&str> = sessions
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["api", "쇼핑몰", "old", "fix login"]);
    let tabs: Vec<Vec<(&str, String)>> = sessions
        .iter()
        .map(|s| {
            let tabs = s["tabs"].as_array().unwrap().iter();
            tabs.map(|t| (t["title"].as_str().unwrap(), drawn(&t["layout"], made)))
                .collect()
        })
        .collect();
    let one = |title, pane: &str| (title, pane.to_string());
    assert_eq!(
        tabs,
        [
            vec![one("code", W1), one("", "w1:p4"), one("agents", "w1:p5")],
            vec![one("작업", W2)],
            vec![one("", "w3:p1")],
            vec![one("", "w4:p1")],
        ]
    );
    for (old, folder) in [
        ("w1:p1", "code/api"),
        ("w1:p2", "code/api"),
        ("w1:p3", "code/api/web"),
        ("w1:p4", "code/api"),
        ("w1:p5", "code/api"),
        ("w2:p1", "code/shop front"),
        ("w2:p2", "code/shop front"),
        ("w2:p3", "문서/보고서"),
        ("w2:p4", "code/shop front"),
        ("w2:p5", "code/shop front"),
        // Its folder is gone.
        ("w3:p1", ""),
        ("w4:p1", "code/api-fix-login"),
    ] {
        let cwd = st["panes"][&made[old]]["cwd"].as_str().unwrap();
        assert!(
            same_folder(cwd, &s.srv.user.join(folder)),
            "{old} is in {cwd}, not in {folder}"
        );
    }
    let labels: Vec<&str> = ["w1:p1", "w1:p2", "w2:p5"]
        .iter()
        .map(|p| st["panes"][&made[*p]]["label"].as_str().unwrap_or("-"))
        .collect();
    assert_eq!(labels, ["-", "server", "서버 로그"]);
    // What herdr shows is shown here: the tab, the session, the pane, and the zoom.
    let (api, shop) = (&sessions[0], &sessions[1]);
    assert_eq!(s.shown(), "api");
    assert_eq!(api["active_tab"], api["tabs"][0]["id"]);
    assert_eq!(api["tabs"][0]["active_pane"], json!(made["w1:p1"]));
    assert_eq!(api["tabs"][0]["zoomed"], Value::Null);
    assert_eq!(shop["tabs"][0]["active_pane"], json!(made["w2:p4"]));
    assert_eq!(shop["tabs"][0]["zoomed"], json!(made["w2:p4"]));
}

/// From a herdr that runs: nothing starts by itself, everything is there, and once is enough.
#[test]
fn everything_is_made_once_and_the_agents_wait_for_enter() {
    let s = Stage::new("all");
    // As many a prompt does: something slow before it is drawn, when it is marked already.
    let rc = s.srv.user.join(".zshrc");
    let slow = "slow() { sleep 0.8 }\nprecmd_functions+=(slow)\n";
    std::fs::write(&rc, std::fs::read_to_string(&rc).unwrap() + slow).unwrap();
    s.answer("snapshot", &s.snapshot(WORK));
    s.answer("front-w1-p2", &front("node"));

    let dry = s.lb(&["import", "herdr", "--dry-run"]);
    dry.has(
        0,
        &[
            "herdr 0.9.5: 4 workspaces, 6 tabs, 12 panes\n",
            "api (w1) becomes a session: 3 tabs, 5 panes\n",
            "    left, 60% x 100%: claude in ~/code/api - runs in herdr, waits here\n",
            "shell \"server\" in ~/code/api - node runs there and is not moved\n",
            "shell in ~/code/old - the folder is gone: your home folder\n",
            "Programs that run there cannot be moved",
            "require(\"recipes.herdr-keys\").setup {}",
            "nothing was made (--dry-run)\n",
        ],
    );
    assert_eq!(s.state()["sessions"], json!([]));

    let said = s.lb(&["--json", "import", "herdr", "--yes"]);
    assert_eq!(said.code, 0, "{}{}", said.out, said.err);
    let v = said.json();
    assert_eq!((&v["made"], &v["failed"]), (&json!(true), &json!([])));
    let made = s.made(&v);
    assert_eq!(made.len(), 12);
    check_work(&s, &made);

    // The commands stand at the prompts, and nothing was started.
    let st = s.state();
    for (old, command) in [
        ("w1:p1", format!("claude --resume {CLAUDES}")),
        ("w1:p4", "codex".into()),
        ("w1:p5", format!("codex resume {CODEXS}")),
        ("w2:p1", "claude".into()),
        ("w2:p2", "claude".into()),
        ("w4:p1", "gemini --resume latest".into()),
    ] {
        let pane = &made[old];
        let text = s.text(pane);
        let last = text.trim_end().lines().last().unwrap_or("");
        assert_eq!(last, format!("% {command}"), "{old}:\n{text}");
        // Once in the words above it, once at the prompt, and not a third time.
        assert_eq!(text.matches(&format!(" {command}\n")).count(), 1, "{text}");
        assert!(st["panes"][pane]["agent"].is_null(), "{old}");
    }
    assert!(s.text(&made["w1:p1"]).contains("End it there first"));
    assert!(s.text(&made["w1:p2"]).contains("node was running there."));
    assert!(s.text(&made["w3:p1"]).contains("code/old is gone"));
    assert_eq!(s.started(), Vec::<String>::new());

    // Enter starts it, there and nowhere else.
    s.call(
        "pane.input",
        json!({ "target": made["w1:p5"], "data": "\r" }),
    );
    let codex = format!("codex|resume {CODEXS}|code/api");
    assert_eq!(s.wait_started(1), [codex]);

    // Once more: nothing new, and nothing is touched. Another session is shown meanwhile.
    let tab = s.state()["sessions"][1]["tabs"][0]["id"].clone();
    s.call("tab.focus", json!({ "tab": tab }));
    let before = s.state();
    s.lb(&["import", "herdr", "--yes"]).has(
        0,
        &[
            "api (w1) is here already as api (s1): nothing new, 5 panes left out\n",
            "everything is here already; --new makes it once more\n",
        ],
    );
    let v = s.lb(&["--json", "import", "herdr", "--yes"]).json();
    assert_eq!(v["made"], false);
    let sessions = |st: &Value| st["sessions"].clone();
    assert_eq!(sessions(&s.state()), sessions(&before));

    // A new tab in herdr is added to its session. What is shown here stays.
    let mut more = s.snapshot(WORK);
    let snap = &mut more["result"]["snapshot"];
    let tab = json!({ "tab_id": "w1:t4", "workspace_id": "w1", "number": 4, "label": "tests" });
    let pane = json!({
        "pane_id": "w1:p6", "tab_id": "w1:t4", "cwd": s.srv.user.join("code/api/web"),
    });
    snap["tabs"].as_array_mut().unwrap().push(tab);
    snap["panes"].as_array_mut().unwrap().push(pane);
    s.answer("snapshot", &more);
    s.lb(&["import", "herdr", "--yes"]).has(
        0,
        &[
            "api (w1) is here already as api (s1): 1 tab, 1 pane more, 5 panes left out\n",
            "added to session api (s1): 1 tab, 1 pane\n",
        ],
    );
    let after = s.state();
    assert_eq!(after["sessions"].as_array().unwrap().len(), 4);
    let (old, new) = (&before["sessions"][0], &after["sessions"][0]);
    assert_eq!(new["tabs"].as_array().unwrap().len(), 4);
    assert_eq!(new["tabs"][3]["title"], "tests");
    for i in 0..3 {
        assert_eq!(new["tabs"][i], old["tabs"][i]);
    }
    assert_eq!(new["active_tab"], old["active_tab"]);
    assert_eq!(s.shown(), "쇼핑몰");

    // herdr was only ever asked what it has.
    let calls = std::fs::read_to_string(s.srv.user.join("herdr/calls")).unwrap();
    for c in calls.lines() {
        assert!(
            ["api snapshot", "session list --json"].contains(&c)
                || c.strip_prefix("pane process-info --pane ")
                    .is_some_and(|p| p.starts_with('w') && !p.contains(' ')),
            "herdr was asked: {c}"
        );
    }
    // Nothing of what the programs there were started with is anywhere.
    let all = after.to_string() + &dry.out + &said.out + &s.text(&made["w1:p2"]);
    assert!(!all.contains("s3cret"));
}

/// `--run` with a herdr that runs: only the agent that has ended there starts.
#[test]
fn run_starts_only_what_has_ended_in_herdr() {
    let s = Stage::new("run");
    s.answer("snapshot", &s.apart());
    let v = s
        .lb(&["--json", "import", "herdr", "--yes", "--run", "-w", "api"])
        .json();
    let made = s.made(&v);
    assert_eq!((made.len(), &v["failed"]), (5, &json!([])));
    let codex = format!("codex|resume {CODEXS}|code/api");
    assert_eq!(s.wait_started(1), [codex]);
    let p5 = s.state()["panes"][&made["w1:p5"]].clone();
    let command = json!(["codex", "resume", CODEXS]);
    assert_eq!((&p5["command"], &p5["resume"]), (&command, &command));
    assert_eq!(p5["agent"], "codex");

    // What is in front there is not a shell: perhaps the agent, which herdr did not recognise.
    s.answer("front-w1-p5", &front("node"));
    let v = s
        .lb(&["--json", "import", "herdr", "--yes", "--run", "--new"])
        .json();
    let find = |id: &str| {
        let tabs = v["workspaces"][0]["tabs"].as_array().unwrap().iter();
        let mut panes = tabs.flat_map(|t| t["panes"].as_array().unwrap());
        panes.find(|p| p["id"] == id).unwrap().clone()
    };
    let p5 = find("w1:p5");
    // The pane of the first import has this conversation, which is the better reason.
    assert_eq!(
        (&p5["start"], &p5["why"]),
        (&json!("waits"), &json!("here"))
    );
    assert_eq!(v["workspaces"][0]["session_name"], "api-2");
    assert_eq!(s.started().len(), 1);
}

/// The whole move: the snapshot is saved, herdr is stopped, everything goes on here.
#[test]
fn a_saved_snapshot_starts_everything_when_herdr_is_off() {
    let mut s = Stage::new("file");
    let file = s.file(&s.snapshot(WORK));
    let args = [
        "--json", "import", "herdr", "--from", &file, "--yes", "--run",
    ];

    // herdr still runs, so nothing starts.
    s.answer("snapshot", &s.snapshot(ONE));
    let v = s.lb(&[&args[..], &["-w", "fix login"]].concat()).json();
    let gemini = &v["workspaces"][0]["tabs"][0]["panes"][0];
    assert_eq!(
        (&gemini["start"], &gemini["why"], &gemini["typed"]),
        (&json!("waits"), &json!("herdr_runs"), &json!(true))
    );
    assert_eq!(s.started(), Vec::<String>::new());

    s.answer("sessions", &sessions(false));
    let said = s.lb(&args);
    assert_eq!(said.code, 0, "{}{}", said.out, said.err);
    let want = [
        format!("claude|--resume {CLAUDES}|code/api"),
        "claude||code/shop front".to_string(),
        "claude||code/shop front".to_string(),
        format!("codex|resume {CODEXS}|code/api"),
        "codex||code/api".to_string(),
    ];
    assert_eq!(s.wait_started(5), want);
    let v = said.json();
    assert_eq!(v["workspaces"][3]["action"], "none");

    // After a restart of the server every agent goes on in its own way, and none takes the
    // conversation of another one.
    std::fs::remove_file(s.srv.user.join("started")).unwrap();
    s.lb(&["server", "stop"]).has(0, &[]);
    let mut child = s.srv.child.take().unwrap();
    s.srv.until(20, "the end of the server", || {
        child.try_wait().unwrap().map(|_| ())
    });
    s.serve();
    assert_eq!(s.wait_started(5), want);
}

/// What cannot be made is named, the rest is there, and the exit code says so.
#[test]
fn what_is_missing_is_said_and_the_rest_is_made() {
    let s = Stage::new("missing");
    s.answer("sessions", &sessions(false));
    // One agent is not installed, one cannot be started.
    std::fs::remove_file(s.srv.user.join("bin/gemini")).unwrap();
    std::fs::remove_file(s.srv.user.join("bin/codex")).unwrap();
    std::fs::write(s.srv.user.join("bin/codex"), "no program").unwrap();
    let file = s.file(&s.snapshot(WORK));
    let said = s.lb(&["import", "herdr", "--from", &file, "--yes", "--run"]);
    said.has(
        1,
        &[
            "made session api (s1): 1 tab, 3 panes\n",
            "made session 쇼핑몰 (s2): 1 tab, 5 panes\n",
            "missing: w1:p4 codex in ~/code/api: ",
            "missing: w1:p5 codex in ~/code/api: ",
            "missing: w4:p1 gemini in ~/code/api-fix-login: ended at once with exit code 127\n",
        ],
    );
    assert_eq!(s.wait_started(3).len(), 3);
    let st = s.state();
    assert_eq!(st["sessions"].as_array().unwrap().len(), 4);
    // What could not be made is new for the next run, and the rest is not.
    let bin = s.srv.script("codex", AGENT);
    assert!(bin.exists());
    let said = s.lb(&["import", "herdr", "--from", &file, "--yes", "--run"]);
    said.has(
        0,
        &[
            "api (w1) is here already as api (s1): 2 tabs, 2 panes more, 3 panes left out\n",
            "added to session api (s1): 2 tabs, 2 panes\n",
        ],
    );
    assert_eq!(s.wait_started(5).len(), 5);
}

#[test]
fn it_asks_and_no_answer_is_no() {
    let s = Stage::new("ask");
    s.answer("snapshot", &s.snapshot(ONE));
    let question = "Make this in Ladybird? [Y/n]";
    for no in ["n\n", "", "no\n", "what\n"] {
        let said = s.lb_in(&["import", "herdr"], no);
        said.has(
            1,
            &[question, "nothing was made; --yes makes it without asking"],
        );
        assert_eq!(s.state()["sessions"], json!([]), "{no:?}");
    }
    // With --json the question is on stderr, and stdout is one document.
    let said = s.lb_in(&["--json", "import", "herdr"], "n\n");
    assert!(said.err.contains(question) && !said.out.contains(question));
    assert_eq!((said.code, &said.json()["made"]), (1, &json!(false)));

    let said = s.lb_in(&["import", "herdr"], "\n");
    said.has(0, &["made session notes (s1): 1 tab, 1 pane\n"]);
    assert_eq!(s.state()["sessions"][0]["name"], "notes");
}

#[test]
fn a_dry_run_starts_no_server() {
    let s = Stage::quiet("dry");
    s.answer("snapshot", &s.snapshot(WORK));
    let said = s.lb(&["import", "herdr", "--dry-run", "--workspace", "쇼핑몰"]);
    said.has(
        0,
        &[
            "warning: ladybirdd is not running, so what was imported before is not left out",
            "쇼핑몰 (w2) becomes a session: 1 tab, 5 panes\n",
        ],
    );
    assert!(!said.out.contains("(w1)"));
    // Neither does an empty herdr.
    s.answer(
        "snapshot",
        &s.snapshot(include_str!("fixtures/herdr/empty.json")),
    );
    let said = s.lb(&["import", "herdr", "--yes"]);
    said.has(
        0,
        &["herdr has no workspaces, so there is nothing to import\n"],
    );
    for f in ["server.json", "ladybird.sock"] {
        assert!(!s.srv.home.join(f).exists(), "{f}");
    }
}

/// The snapshot has no splits, as from a herdr that names them only when asked.
#[test]
fn a_snapshot_without_splits_asks_for_them() {
    let s = Stage::quiet("splits");
    let mut v = s.snapshot(WORK);
    let layouts = v["result"]["snapshot"]
        .as_object_mut()
        .unwrap()
        .remove("layouts");
    s.answer("snapshot", &v);
    let one = |i: usize| json!({ "result": { "layout": layouts.as_ref().unwrap()[i] } });
    s.answer("layout-w1-p1", &one(0));
    let v = s.lb(&["--json", "import", "herdr", "--dry-run"]).json();
    let tab = |w: usize| &v["workspaces"][w]["tabs"][0];
    assert_eq!(tab(0)["divided"], true);
    assert_eq!(drawn(&tab(0)["layout"], &HashMap::new()), W1);
    // This one got no answer.
    assert_eq!(tab(1)["divided"], false);
    let said = s.lb(&["import", "herdr", "--dry-run"]);
    said.has(
        0,
        &["작업 - herdr did not say how it is divided: side by side\n"],
    );
}

#[test]
fn every_failure_has_a_sentence_that_helps() {
    let s = Stage::quiet("errors");
    let import = |args: &[&str]| s.lb(&[&["import", "herdr"], args].concat());
    let dry = || import(&["--dry-run"]);

    // Not running.
    dry().has(1, &["herdr is not running", "--from FILE"]);
    import(&["--dry-run", "--session", "work"]).has(
        1,
        &["herdr's session work is not running", "herdr session list"],
    );
    // Another protocol: said, and read as far as it can be.
    let mut v = s.snapshot(ONE);
    v["result"]["snapshot"]["protocol"] = json!(23);
    s.answer("snapshot", &v);
    dry().has(0, &["this herdr speaks protocol 23, and 22 is known here"]);
    s.answer(
        "snapshot",
        &json!({ "result": { "snapshot": { "protocol": 30 } } }),
    );
    dry().has(1, &["protocol 30 is not known here (22 is)"]);
    // Something else is called herdr.
    s.srv.script("herdr", "#!/bin/sh\necho hello\n");
    dry().has(1, &["herdr said: hello; see `herdr status`"]);
    s.srv.script("herdr", "#!/bin/sh\nexit 3\n");
    dry().has(1, &["herdr gave no answer"]);
    // Not installed.
    std::fs::remove_file(s.srv.user.join("bin/herdr")).unwrap();
    dry().has(1, &["there is no `herdr` on the PATH", "--from FILE"]);

    // Files.
    import(&["--dry-run", "--from", "nowhere.json"]).has(1, &["nowhere.json"]);
    let bad = s.srv.user.join("bad.json");
    std::fs::write(&bad, "{\"result\": ").unwrap();
    import(&["--dry-run", "--from", "bad.json"]).has(
        1,
        &[
            "bad.json is no snapshot of herdr",
            "herdr api snapshot > FILE",
        ],
    );
    let file = s.file(&s.snapshot(WORK));
    import(&["--dry-run", "--from", &file, "-w", "web"]).has(
        1,
        &["herdr has no workspace \"web\"; name one: api (w1), 쇼핑몰 (w2)"],
    );
    let text = s.snapshot(ONE).to_string();
    s.lb_in(&["import", "herdr", "--from", "-"], &text)
        .has(1, &["pass --yes or --dry-run"]);
    s.lb_in(&["import", "herdr", "--from", "-", "--dry-run"], &text)
        .has(0, &["notes (w1) becomes a session: 1 tab, 1 pane\n"]);

    s.lb(&["--server", "ws://127.0.0.1:1", "import", "herdr"])
        .has(1, &["on the computer it runs on"]);
    // None of this needed a server.
    assert!(!s.srv.home.join("server.json").exists());
}

// ------------------------------------------------------------------ a real herdr

/// A herdr with its own home, configuration and server; never the one of whoever runs the tests.
struct Own {
    program: PathBuf,
    home: PathBuf,
    server: Option<Child>,
}

impl Own {
    fn find() -> Option<PathBuf> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let user = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/bin"));
        std::env::split_paths(&path)
            .chain(user)
            .map(|d| d.join("herdr"))
            .find(|p| p.is_file())
    }

    /// Nothing of the environment gets through, above all no `HERDR_…`.
    fn command(&self) -> Command {
        let mut c = Command::new(&self.program);
        c.env_clear()
            .env("HOME", &self.home)
            .env("HERDR_CONFIG_PATH", self.home.join("config.toml"))
            .env("PATH", "/usr/bin:/bin")
            .env("HISTFILE", "/dev/null")
            .env("TERM", "xterm-256color")
            .current_dir(&self.home)
            .stdin(Stdio::null());
        c
    }

    fn ask(&self, args: &[&str]) -> Value {
        let o = self.command().args(args).output().unwrap();
        let out = String::from_utf8_lossy(&o.stdout);
        assert!(
            o.status.success(),
            "herdr {args:?}: {out}{}",
            String::from_utf8_lossy(&o.stderr)
        );
        serde_json::from_str(&out).unwrap_or(Value::Null)
    }
}

impl Drop for Own {
    fn drop(&mut self) {
        // Its server ends its panes; it is this one, by its home folder.
        let _ = self.command().args(["server", "stop"]).output();
        if let Some(mut c) = self.server.take() {
            let from = Instant::now();
            while from.elapsed() < Duration::from_secs(10) {
                if let Ok(Some(_)) = c.try_wait() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// From a real herdr to a real ladybirdd, with folders, splits, names and an agent.
#[test]
fn from_a_real_herdr() {
    let Some(program) = Own::find() else {
        eprintln!("skipped: herdr is not installed, so nothing was asked of a real one");
        return;
    };
    let s = Stage::new("real");
    let mut own = Own {
        program,
        home: s.srv.user.join("h"),
        server: None,
    };
    std::fs::create_dir_all(&own.home).unwrap();
    std::fs::write(
        own.home.join("config.toml"),
        "onboarding = false\n\
         [terminal]\ndefault_shell = \"/bin/sh\"\nshell_mode = \"non_login\"\n\
         [update]\nversion_check = false\nmanifest_check = false\n\
         [session]\nresume_agents_on_restore = false\n\
         [ui.sound]\nenabled = false\n\
         [ui.toast]\ndelivery = \"off\"\n",
    )
    .unwrap();
    // Before anything else: its socket is in the new home folder.
    let list = own.ask(&["session", "list", "--json"]);
    let socket = list["sessions"][0]["socket_path"].as_str().unwrap();
    assert!(socket.starts_with(own.home.to_str().unwrap()), "{socket}");
    assert_eq!(list["sessions"][0]["running"], false);

    // `lb` finds this herdr and no other one.
    let word = |p: &Path| format!("'{}'", p.to_str().unwrap());
    s.srv.script(
        "herdr",
        &format!(
            "#!/bin/sh\nexec env -i HOME={0} HERDR_CONFIG_PATH={0}/config.toml PATH=/usr/bin:/bin {1} \
             \"$@\"\n",
            word(&own.home),
            word(&own.program)
        ),
    );
    let import = |args: &[&str]| s.lb(&[&["--json", "import", "herdr"], args].concat());
    s.lb(&["import", "herdr", "--dry-run"])
        .has(1, &["herdr is not running"]);

    let log = std::fs::File::create(own.home.join("server.log")).unwrap();
    own.server = Some(
        own.command()
            .arg("server")
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    s.srv.until(20, "herdr", || {
        let list = own.ask(&["session", "list", "--json"]);
        (list["sessions"][0]["running"] == true).then_some(())
    });
    s.lb(&["import", "herdr", "--dry-run"]).has(
        0,
        &["herdr has no workspaces, so there is nothing to import"],
    );

    let folder = |p: &str| s.srv.user.join(p).to_str().unwrap().to_string();
    let (api, shop) = (folder("code/api"), folder("code/shop front"));
    let made = own.ask(&["workspace", "create", "--cwd", &api, "--label", "상점 api"]);
    let first = made["result"]["root_pane"]["pane_id"]
        .as_str()
        .or(made["result"]["pane"]["pane_id"].as_str())
        .unwrap_or("w1:p1")
        .to_string();
    let split = |pane: &str, way: &str, ratio: &str, cwd: &str| {
        let r = own.ask(&[
            "pane",
            "split",
            "--pane",
            pane,
            "--direction",
            way,
            "--ratio",
            ratio,
            "--cwd",
            cwd,
            "--no-focus",
        ]);
        let p = r["result"]["pane"]["pane_id"].as_str();
        p.unwrap_or_else(|| panic!("{r}")).to_string()
    };
    let right = split(&first, "right", "0.7", &shop);
    let below = split(&right, "down", "0.4", &api);
    own.ask(&["pane", "rename", &right, "로그"]);
    own.ask(&["pane", "run", &below, "cat"]);
    // herdr knows an agent by the name of its program, and its integration reports the conversation.
    let agent = own.home.join("claude");
    std::fs::write(&agent, "#!/bin/sh\nwhile :; do sleep 1; done\n").unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    own.ask(&["pane", "run", &first, agent.to_str().unwrap()]);
    s.srv.until(20, "the agent in herdr", || {
        let all = own.ask(&["api", "snapshot"]);
        let panes = all["result"]["snapshot"]["panes"].as_array()?.clone();
        let is_it = |p: &Value| p["pane_id"] == first.as_str() && p["agent"] == "claude";
        panes.iter().any(is_it).then_some(())
    });
    let id = "11111111-2222-4333-8444-555555555555";
    own.ask(&[
        "pane",
        "report-agent-session",
        &first,
        "--source",
        "herdr:claude",
        "--agent",
        "claude",
        "--agent-session-id",
        id,
    ]);
    let before = own.ask(&["api", "snapshot"]);

    let v = s.srv.until(20, "the program in front", || {
        let v = import(&["--dry-run"]).json();
        let cat = v["workspaces"][0]["tabs"][0]["panes"][2]["program"] == "cat";
        cat.then_some(v)
    });
    assert_eq!(
        v["herdr"]["protocol"],
        before["result"]["snapshot"]["protocol"]
    );
    let said = import(&["--yes", "--run"]);
    assert_eq!(said.code, 0, "{}{}", said.out, said.err);
    let v = said.json();
    let made = s.made(&v);
    let st = s.state();
    assert_eq!(st["sessions"][0]["name"], "상점 api");
    let tab = &st["sessions"][0]["tabs"][0];
    assert_eq!(
        drawn(&tab["layout"], &made),
        format!("row(70 {first}, 30 column(40 {right}, 60 {below}))")
    );
    assert_eq!(st["panes"][&made[&right]]["label"], "로그");
    for (pane, want) in [(&first, &api), (&right, &shop), (&below, &api)] {
        let cwd = st["panes"][&made[pane]]["cwd"].as_str().unwrap();
        assert!(same_folder(cwd, Path::new(want)), "{pane}: {cwd}");
    }
    // It is at work there, so it waits here, with --run as well.
    let claude = &v["workspaces"][0]["tabs"][0]["panes"][0];
    assert_eq!(claude["command"], json!(["claude", "--resume", id]));
    assert_eq!(
        (&claude["why"], &claude["typed"]),
        (&json!("runs_in_herdr"), &json!(true))
    );
    assert_eq!(s.started(), Vec::<String>::new());
    let again = import(&["--yes"]).json();
    assert_eq!(
        (&again["made"], &again["workspaces"][0]["action"]),
        (&json!(false), &json!("none"))
    );

    // herdr has what it had before, and shows it.
    let after = own.ask(&["api", "snapshot"]);
    let what = |v: &Value| without_status(&v["result"]["snapshot"]);
    assert_eq!(what(&after), what(&before));
}

/// What herdr has, without what its programs do.
fn without_status(snapshot: &Value) -> Value {
    fn walk(v: &mut Value) {
        match v {
            Value::Object(m) => {
                m.retain(|k, _| !k.contains("status") && !k.contains("title") && k != "revision");
                m.values_mut().for_each(walk);
            }
            Value::Array(a) => a.iter_mut().for_each(walk),
            _ => {}
        }
    }
    let mut v = snapshot.clone();
    walk(&mut v);
    v
}
