//! Snapshots recorded from a herdr 0.9.5 with invented workspaces (tests/fixtures/herdr), as they are
//! and changed into broken and hostile ones.

use super::*;
use serde_json::json;
use std::process::Command;

const EMPTY: &str = include_str!("../tests/fixtures/herdr/empty.json");
const ONE: &str = include_str!("../tests/fixtures/herdr/one.json");
const WORK: &str = include_str!("../tests/fixtures/herdr/work.json");
const AGENTS: &str = include_str!("../tests/fixtures/herdr/agents.json");
const LAYOUT: &str = include_str!("../tests/fixtures/herdr/pane-layout.json");
const FRONT: &str = include_str!("../tests/fixtures/herdr/process-info.json");

fn value(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}

/// The recorded answer with changes to its snapshot.
fn changed(s: &str, change: impl FnOnce(&mut Value)) -> Value {
    let mut v = value(s);
    change(&mut v["result"]["snapshot"]);
    v
}

fn read(v: &Value) -> Herd {
    Herd::read(v, &mut |_| None).unwrap()
}

fn error(v: &Value) -> String {
    match Herd::read(v, &mut |_| None) {
        Ok(_) => panic!("it was read: {v}"),
        Err(e) => e.to_string(),
    }
}

fn tab<'a>(h: &'a Herd, id: &str) -> &'a Tab {
    let mut tabs = h.spaces.iter().flat_map(|s| &s.tabs);
    tabs.find(|t| t.id == id)
        .unwrap_or_else(|| panic!("no tab {id}"))
}

fn pane<'a>(h: &'a Herd, id: &str) -> &'a Pane {
    h.panes()
        .find(|p| p.id == id)
        .unwrap_or_else(|| panic!("no pane {id}"))
}

/// `row(25 w2:p1, …)`: the shares in percent.
fn drawn(t: &Tree) -> String {
    match t {
        Tree::Pane(id) => id.clone(),
        Tree::Split { across, parts } => {
            let parts: Vec<String> = parts
                .iter()
                .map(|(s, t)| format!("{} {}", (s * 1000.0).round() / 10.0, drawn(t)))
                .collect();
            let way = if *across { "row" } else { "column" };
            format!("{way}({})", parts.join(", "))
        }
    }
}

const W1: &str = "row(60 w1:p1, 40 column(30 w1:p2, 70 w1:p3))";
const W2: &str = "row(25 w2:p1, 52.5 column(50 w2:p2, 50 row(50 w2:p4, 50 w2:p5)), 22.5 w2:p3)";

#[test]
fn one_pane() {
    let h = read(&value(ONE));
    assert_eq!((h.version.as_str(), h.protocol), ("0.9.5", PROTOCOL));
    assert_eq!(h.focus.as_deref(), Some("w1:t1"));
    assert_eq!(h.notes, Vec::<String>::new());
    assert_eq!(h.spaces.len(), 1);
    let s = &h.spaces[0];
    assert_eq!((s.id.as_str(), s.name.as_str()), ("w1", "notes"));
    assert_eq!(s.active.as_deref(), Some("w1:t1"));
    let t = &s.tabs[0];
    assert_eq!((t.name.as_deref(), t.number), (None, 1));
    assert!(t.divided && !t.zoomed);
    assert_eq!(t.tree, Tree::Pane("w1:p1".into()));
    assert_eq!(
        t.panes,
        [Pane {
            id: "w1:p1".into(),
            name: None,
            folder: Some("/Users/demo/notes".into()),
            front_folder: Some("/Users/demo/notes".into()),
            agent: None,
            talk: None,
        }]
    );
}

#[test]
fn an_empty_herdr_has_nothing_and_says_nothing() {
    let h = read(&value(EMPTY));
    assert!(h.spaces.is_empty() && h.notes.is_empty() && h.focus.is_none());
}

#[test]
fn workspaces_tabs_splits_and_names() {
    let h = read(&value(WORK));
    assert_eq!(h.notes, Vec::<String>::new());
    let names: Vec<&str> = h.spaces.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["api", "쇼핑몰", "old", "fix login"]);
    let tabs: Vec<(&str, Option<&str>)> = h
        .spaces
        .iter()
        .flat_map(|s| &s.tabs)
        .map(|t| (t.id.as_str(), t.name.as_deref()))
        .collect();
    assert_eq!(
        tabs,
        [
            ("w1:t1", Some("code")),
            // It is called 2 because it is the second one, not because somebody named it so.
            ("w1:t2", None),
            ("w1:t3", Some("agents")),
            ("w2:t1", Some("작업")),
            ("w3:t1", None),
            ("w4:t1", None),
        ]
    );
    assert_eq!(drawn(&tab(&h, "w1:t1").tree), W1);
    let t = tab(&h, "w2:t1");
    assert_eq!(drawn(&t.tree), W2);
    assert!(t.zoomed && t.divided);
    assert_eq!(t.active.as_deref(), Some("w2:p4"));
    assert_eq!(pane(&h, "w2:p5").name.as_deref(), Some("서버 로그"));
    let folder = pane(&h, "w2:p3").folder.as_deref();
    assert_eq!(folder, Some("/Users/demo/문서/보고서"));
    // The panes keep the order in which herdr shows them.
    let ids: Vec<&str> = t.panes.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["w2:p1", "w2:p2", "w2:p4", "w2:p5", "w2:p3"]);
}

#[test]
fn agents_with_and_without_a_known_conversation() {
    let h = read(&value(WORK));
    let talk = |id: &str| pane(&h, id).talk.as_ref().map(|t| t.value.as_str());
    let agent = |id: &str| pane(&h, id).agent.as_deref();
    assert_eq!(agent("w1:p1"), Some("claude"));
    assert_eq!(talk("w1:p1"), Some("0b5c7a52-3d1e-4c5f-9a77-0d6b1c9e2f11"));
    assert_eq!((agent("w1:p4"), talk("w1:p4")), (Some("codex"), None));
    // This one has ended: herdr still knows its conversation, but no agent.
    assert_eq!(agent("w1:p5"), None);
    assert_eq!(talk("w1:p5"), Some("0199a213-81c0-7800-8aa1-bbab2a035a53"));

    let h = read(&value(AGENTS));
    assert_eq!(h.notes, Vec::<String>::new());
    let with: Vec<&Pane> = h.panes().filter(|p| p.talk.is_some()).collect();
    assert_eq!(with.len(), 18);
    for p in with {
        let t = p.talk.as_ref().unwrap();
        assert_eq!(p.agent.as_ref(), Some(&t.agent));
        assert_eq!(t.path, matches!(t.agent.as_str(), "omp" | "pi"), "{t:?}");
    }
}

/// herdr's command prints `{"result": {"snapshot": …}}`; a saved file may hold a part of that.
#[test]
fn the_snapshot_is_found_in_the_answer_and_by_itself() {
    let whole = value(WORK);
    for v in [
        whole.clone(),
        whole["result"].clone(),
        whole["result"]["snapshot"].clone(),
    ] {
        assert_eq!(read(&v).panes().count(), 12);
    }
}

fn layouts(s: &mut Value) -> &mut Vec<Value> {
    s["layouts"].as_array_mut().unwrap()
}

#[test]
fn split_names_and_places_say_the_same() {
    for (id, want) in [("w1:t1", W1), ("w2:t1", W2)] {
        // Other names, with the places of the splits.
        let v = changed(WORK, |s| {
            for l in layouts(s) {
                for (i, c) in l["splits"].as_array_mut().unwrap().iter_mut().enumerate() {
                    c["id"] = json!(format!("cut-{i}"));
                }
            }
        });
        assert_eq!(drawn(&tab(&read(&v), id).tree), want);
        // Names only, as in a window too small for any pane to have a size.
        let v = changed(WORK, |s| {
            for l in layouts(s) {
                for p in l["panes"].as_array_mut().unwrap() {
                    p["rect"] = Value::Null;
                }
            }
        });
        assert_eq!(drawn(&tab(&read(&v), id).tree), want);
    }
    // Without the splits the places of the panes remain: 32 and 31 of 63 columns.
    let v = changed(WORK, |s| {
        for l in layouts(s) {
            l["splits"] = json!([]);
        }
    });
    let h = read(&v);
    assert_eq!(drawn(&tab(&h, "w1:t1").tree), W1);
    assert_eq!(
        drawn(&tab(&h, "w2:t1").tree),
        "row(25 w2:p1, 52.5 column(50 w2:p2, 50 row(50.8 w2:p4, 49.2 w2:p5)), 22.5 w2:p3)"
    );
}

/// The columns of a narrow window are rounded; the split knows what was meant.
#[test]
fn the_split_is_believed_before_the_columns() {
    let v = changed(WORK, |s| {
        s["layouts"][0]["splits"][0]["ratio"] = json!(0.61);
        s["layouts"][0]["splits"][0]["id"] = json!("other");
    });
    assert_eq!(
        drawn(&tab(&read(&v), "w1:t1").tree),
        "row(61 w1:p1, 39 column(30 w1:p2, 70 w1:p3))"
    );
}

#[test]
fn split_names_that_contradict_the_places_are_not_used() {
    let v = changed(WORK, |s| {
        // The split of the second half is said to be in the first one.
        s["layouts"][0]["splits"][1]["id"] = json!("split_1_0");
    });
    assert_eq!(drawn(&tab(&read(&v), "w1:t1").tree), W1);
}

#[test]
fn a_snapshot_without_layouts_asks_for_them() {
    let v = changed(WORK, |s| {
        s.as_object_mut().unwrap().remove("layouts");
    });
    let mut asked = Vec::new();
    let h = Herd::read(&v, &mut |p| {
        asked.push(p.to_string());
        (p == "w2:p1").then(|| value(LAYOUT)["result"]["layout"].clone())
    })
    .unwrap();
    // Only the tabs with more than one pane, by their first one.
    assert_eq!(asked, ["w1:p1", "w2:p1"]);
    assert_eq!(drawn(&tab(&h, "w2:t1").tree), W2);
    assert!(tab(&h, "w2:t1").divided);
    // No answer about the other one: side by side, and that is said.
    let t = tab(&h, "w1:t1");
    assert_eq!(drawn(&t.tree), "row(33.3 w1:p1, 33.3 w1:p2, 33.3 w1:p3)");
    assert!(!t.divided);
    assert!(tab(&h, "w1:t2").divided);
}

#[test]
fn a_layout_about_other_panes_is_not_used() {
    let spoil: &[fn(&mut Value)] = &[
        |l| {
            l["panes"].as_array_mut().unwrap().pop();
        },
        |l| l["panes"][1]["pane_id"] = json!("w1:p1"),
        |l| l["panes"][1]["pane_id"] = json!("w9:p9"),
        |l| l["panes"][1]["pane_id"] = json!("--help"),
        |l| {
            let p = l["panes"][0].clone();
            l["panes"].as_array_mut().unwrap().push(p);
        },
        // Every pane in the same place.
        |l| {
            l["splits"] = json!([]);
            for p in l["panes"].as_array_mut().unwrap() {
                p["rect"] = json!({ "x": 0, "y": 0, "width": 120, "height": 40 });
            }
        },
    ];
    for (i, spoil) in spoil.iter().enumerate() {
        let v = changed(WORK, |s| spoil(&mut s["layouts"][0]));
        let h = read(&v);
        let t = tab(&h, "w1:t1");
        assert!(!t.divided, "{i}");
        assert_eq!(t.panes.len(), 3, "{i}");
        sound(&h);
    }
}

#[test]
fn a_tree_without_some_panes_fills_the_room() {
    let h = read(&value(WORK));
    let tree = &tab(&h, "w2:t1").tree;
    let only = |keep: &[&str]| tree.only(&|id| keep.contains(&id)).map(|t| drawn(&t));
    assert_eq!(only(&[]), None);
    assert_eq!(only(&["w2:p5"]).unwrap(), "w2:p5");
    // 25 to 22.5.
    assert_eq!(
        only(&["w2:p1", "w2:p3"]).unwrap(),
        "row(52.6 w2:p1, 47.4 w2:p3)"
    );
    // The column is left with one row, whose panes move up into the outer one.
    assert_eq!(
        only(&["w2:p1", "w2:p4", "w2:p5"]).unwrap(),
        "row(32.3 w2:p1, 33.9 w2:p4, 33.9 w2:p5)"
    );
    assert_eq!(drawn(&tree.only(&|_| true).unwrap()), W2);
}

// ------------------------------------------------------------------ answers that are none

#[test]
fn what_is_no_snapshot_is_said() {
    for v in [
        json!({}),
        json!([1, 2]),
        json!("workspaces"),
        json!({ "workspaces": [], "tabs": [] }),
        json!({ "result": { "snapshot": { "workspaces": {}, "tabs": [], "panes": [] } } }),
    ] {
        let e = error(&v);
        assert!(e.contains("this is no snapshot of herdr"), "{e}");
        assert!(e.contains("herdr api snapshot > FILE"), "{e}");
    }
    // Saved while herdr was not running.
    let e = error(&json!({
        "error": { "code": "server_not_running", "message": "no server\u{7}\r\n is running" }
    }));
    assert!(
        e.contains("an error of herdr, not a snapshot (no server is running)"),
        "{e}"
    );
    // A protocol whose answer looks different.
    let e = error(&json!({ "result": { "snapshot": { "protocol": 31, "spaces": [] } } }));
    assert!(e.contains("protocol 31 is not known here (22 is)"), "{e}");
}

/// Another protocol whose answer can be read is read; the caller says that it is another one.
#[test]
fn another_protocol_that_can_be_read_is_read() {
    let v = changed(WORK, |s| s["protocol"] = json!(23));
    let h = read(&v);
    assert_eq!((h.protocol, h.panes().count()), (23, 12));
    let v = changed(WORK, |s| s["protocol"] = json!("new"));
    assert_eq!(read(&v).protocol, 0);
}

#[test]
fn answers_of_the_command() {
    let trouble = |ok, out: &str, err: &str| {
        answer(ok, out.as_bytes(), err.as_bytes()).expect_err("this is no answer")
    };
    assert_eq!(
        answer(true, ONE.as_bytes(), b"").unwrap()["snapshot"]["protocol"],
        22
    );
    // `session list --json` has no `result`.
    assert_eq!(
        answer(true, br#"{"sessions":[]}"#, b"warning").unwrap(),
        json!({ "sessions": [] })
    );
    let off =
        r#"{"id":"x","error":{"code":"server_not_running","message":"no server is running"}}"#;
    for t in [trouble(false, "", off), trouble(true, off, "")] {
        assert_eq!(t, Trouble::Off("no server is running".into()));
        assert_eq!(t.to_string(), "herdr is not running");
    }
    let other = r#"{"error":{"code":"pane_not_found","message":"pane w9:p9 not found"}}"#;
    assert_eq!(
        trouble(false, "", other).to_string(),
        "herdr said: pane w9:p9 not found"
    );
    // An older one that does not know the command prints words.
    assert_eq!(
        trouble(false, "", "error: unknown\u{7} command\r\n  'api'\n").to_string(),
        "herdr said: error: unknown command 'api'"
    );
    assert_eq!(trouble(false, "", "").to_string(), "herdr gave no answer");
    assert_eq!(trouble(true, "[1]", "").to_string(), "herdr said: [1]");
    // Success with an answer cut off.
    let cut = trouble(true, &ONE[..200], "");
    assert!(matches!(cut, Trouble::Other(_)));
}

#[test]
fn a_session_name_that_looks_like_an_option_is_refused() {
    for bad in ["", "-h", "--remote=evil", "a\nb", &"x".repeat(200)] {
        let e = Herdr::new(Some(bad.into())).err().map(|e| e.to_string());
        assert!(e.is_some_and(|e| e.contains("--session needs")), "{bad:?}");
    }
    assert!(Herdr::new(Some("work".into())).is_ok());
}

// ------------------------------------------------------------------ what is in front

#[test]
fn only_the_name_of_a_program_is_taken() {
    let recorded = value(FRONT)["result"].clone();
    assert_eq!(front(&recorded), Front::Program("cat".into()));

    let of = |name: &str, own: bool| {
        front(&json!({ "process_info": {
            "foreground_process_group_id": 7,
            "shell_pid": if own { 7 } else { 5 },
            "foreground_processes": [
                { "name": "helper", "pid": 8, "cmdline": "helper --token s3cret" },
                { "name": name, "pid": 7, "cmdline": "x --token s3cret", "argv": ["x", "s3cret"] },
            ],
        }}))
    };
    let program = |n: &str| Front::Program(n.into());
    assert_eq!(of("zsh", true), Front::Shell);
    assert_eq!(of("-zsh", true), Front::Shell);
    // A script, or a shell somebody started in the shell.
    assert_eq!(of("zsh", false), program("zsh"));
    // `lb import herdr` itself, typed in a pane of herdr.
    assert_eq!(of("lb", false), Front::Shell);
    assert_eq!(of("/opt/homebrew/bin/node", false), program("node"));
    // A title that a program gave itself can hold everything.
    assert_eq!(of("node --token=s3cret", false), program("node"));
    assert_eq!(of("node /Users/demo/s3cret", false), program("node"));
    assert_eq!(of("/usr/bin/node /tmp/s3cret", false), program("node"));
    assert_eq!(of("no\u{1b}\u{7}de", false), program("node"));
    assert_eq!(of("claude.exe", false), program("claude"));
    assert_eq!(of("", false), Front::Unknown);
    assert_eq!(of(&"x".repeat(500), false), program(&"x".repeat(32)));

    for v in [
        Value::Null,
        json!({}),
        json!({ "process_info": 4 }),
        json!({ "process_info": { "foreground_processes": [] } }),
        json!({ "process_info": { "foreground_processes": [{}] } }),
        json!({ "process_info": { "foreground_processes": "zsh" } }),
    ] {
        assert_eq!(front(&v), Front::Unknown, "{v}");
    }
}

#[cfg(unix)]
#[test]
fn a_herdr_that_does_not_end_or_never_stops_talking_is_stopped() {
    let run = |script: &str, patience: u64| {
        let child = Command::new("/bin/sh")
            .args(["-c", script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let from = Instant::now();
        let r = finish(child, Duration::from_millis(patience));
        // It is waited for, so no process of this id is left.
        let left = Command::new("/bin/sh")
            .args(["-c", &format!("kill -0 {pid} 2>/dev/null")])
            .status()
            .unwrap()
            .success();
        assert!(!left, "{script}");
        (r, from.elapsed())
    };
    let (r, _) = run("printf out; printf err >&2; exit 3", 10_000);
    assert_eq!(r, Ok((false, b"out".to_vec(), b"err".to_vec())));
    let (r, took) = run("exec sleep 30", 300);
    let late = Trouble::Other("herdr did not answer in time".into());
    assert_eq!(r, Err(late.clone()));
    assert!(took < Duration::from_secs(10), "{took:?}");
    // Its output is closed, but it goes on.
    let (r, took) = run("exec >&- 2>&-; exec sleep 30", 300);
    assert_eq!(r, Err(late));
    assert!(took < Duration::from_secs(10), "{took:?}");
    let (r, _) = run("exec yes", 60_000);
    assert_eq!(r, Err(Trouble::Other("herdr's answer has no end".into())));
}

// ------------------------------------------------------------------ hostile ones

/// What holds for every snapshot that is accepted, whatever was in it.
fn sound(h: &Herd) {
    let clean = |s: &str| text::clean(s) == s && !s.contains(['\n', '\t']);
    let id_ok = |s: &str| {
        s.len() <= 64
            && s.starts_with(|c: char| c.is_ascii_alphanumeric())
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b":_-.".contains(&b))
    };
    let mut seen = HashSet::new();
    assert!(h.notes.len() <= MAX_NOTES + 1);
    assert!(h.notes.iter().all(|n| clean(n)), "{:?}", h.notes);
    assert!(clean(&h.version) && h.version.chars().count() <= 32);
    for s in &h.spaces {
        assert!(
            id_ok(&s.id) && clean(&s.name) && !s.name.is_empty(),
            "{s:?}"
        );
        assert!(s.name.chars().count() <= 128);
        assert!(!s.tabs.is_empty());
        for t in &s.tabs {
            assert!(id_ok(&t.id) && t.name.as_deref().is_none_or(clean), "{t:?}");
            assert!(!t.panes.is_empty() && t.panes.len() <= MAX_TAB_PANES);
            let mut inside = Vec::new();
            whole(&t.tree, &mut inside);
            let mut mine: Vec<&str> = t.panes.iter().map(|p| p.id.as_str()).collect();
            inside.sort_unstable();
            mine.sort_unstable();
            assert_eq!(inside, mine, "the tree has each pane once");
            for p in &t.panes {
                assert!(id_ok(&p.id) && seen.insert(p.id.clone()), "{p:?}");
                assert!(p.name.as_deref().is_none_or(clean));
                assert!(p.agent.as_deref().is_none_or(clean));
                for f in [&p.folder, &p.front_folder].into_iter().flatten() {
                    assert!(!f.chars().any(char::is_control) && f.len() <= MAX_PATH);
                    assert!(Path::new(f).is_absolute());
                }
                if let Some(t) = &p.talk {
                    assert!(clean(&t.agent) && clean(&t.value));
                    if t.path {
                        assert!(Path::new(&t.value).is_absolute());
                    } else {
                        assert!(t.value.starts_with(|c: char| c.is_ascii_alphanumeric()));
                        assert!(!t.value.contains([' ', '$', ';', '`', '/', '\'']), "{t:?}");
                    }
                }
            }
        }
    }
}

/// Every split has at least two parts, whose shares are usable and add up to 1; none is in one of the
/// same direction.
fn whole<'a>(t: &'a Tree, panes: &mut Vec<&'a str>) {
    match t {
        Tree::Pane(id) => panes.push(id),
        Tree::Split { across, parts } => {
            assert!(parts.len() > 1);
            let sum: f64 = parts.iter().map(|(s, _)| s).sum();
            assert!((sum - 1.0).abs() < 1e-6, "{sum}");
            for (s, t) in parts {
                assert!(*s >= MIN_SHARE && *s < 1.0, "{s}");
                assert!(!matches!(t, Tree::Split { across: x, .. } if x == across));
                whole(t, panes);
            }
        }
    }
}

fn depth(t: &Tree) -> usize {
    match t {
        Tree::Pane(_) => 0,
        Tree::Split { parts, .. } => 1 + parts.iter().map(|(_, t)| depth(t)).max().unwrap(),
    }
}

#[test]
fn the_recorded_ones_are_sound() {
    for s in [EMPTY, ONE, WORK, AGENTS] {
        sound(&read(&value(s)));
    }
}

/// An id goes back to herdr as an argument, so it must not be able to be an option.
#[test]
fn ids_that_look_like_options_or_hold_other_characters_are_left_out() {
    let long = "w".repeat(65);
    for bad in [
        "--help", "-p", "", "w1:p1 x", "w1\n:p1", "w1;ls", "$(ls)", "../x", "쇼핑", &long,
    ] {
        let v = changed(WORK, |s| s["panes"][0]["pane_id"] = json!(bad));
        let h = read(&v);
        assert_eq!(h.panes().count(), 11, "{bad:?}");
        assert!(
            h.notes[0].contains("a pane without a usable id"),
            "{:?}",
            h.notes
        );
        sound(&h);
        let v = changed(WORK, |s| s["tabs"][3]["tab_id"] = json!(bad));
        let h = read(&v);
        assert_eq!(h.panes().count(), 7, "{bad:?}");
        sound(&h);
        let v = changed(WORK, |s| s["workspaces"][1]["workspace_id"] = json!(bad));
        let h = read(&v);
        assert_eq!((h.spaces.len(), h.panes().count()), (3, 7), "{bad:?}");
        let last = h.notes.last().map(String::as_str);
        assert_eq!(last, Some("1 tab belongs to no workspace and was left out"));
        sound(&h);
    }
}

/// The value becomes an argument of the agent and stands at a prompt.
#[test]
fn a_conversation_that_is_no_id_is_left_out_and_said() {
    let with = |s: Value| {
        let v = changed(WORK, |w| w["panes"][0]["agent_session"] = s);
        let h = read(&v);
        sound(&h);
        (pane(&h, "w1:p1").talk.clone(), h.notes)
    };
    let id = |v: &str| json!({ "agent": "claude", "kind": "id", "value": v });
    let long = "a".repeat(MAX_TALK + 1);
    for bad in [
        "--dangerously-skip-permissions",
        "-p",
        "",
        "x; rm -rf ~",
        "$(id)",
        "`id`",
        "a b",
        "a\nb",
        "a\u{1b}[2Jb",
        "a'b",
        "../x",
        &long,
    ] {
        let (talk, notes) = with(id(bad));
        assert_eq!(talk, None, "{bad:?}");
        assert_eq!(notes.len(), 1, "{bad:?}");
        assert!(
            notes[0].contains("pane w1:p1 is no id and no path"),
            "{notes:?}"
        );
    }
    let path = |v: &str| json!({ "agent": "pi", "kind": "path", "value": v });
    for bad in [
        path("sessions/x.jsonl"),
        path("--session"),
        path("/x/\u{7}y"),
        // It would look like `/x/lmth.y` and be something else.
        path("/x/\u{202e}y.html"),
        json!({ "agent": "pi", "kind": "url", "value": "https://example.org" }),
        json!({ "agent": "claude", "kind": "id", "value": 7 }),
        json!({ "agent": 1, "kind": "id", "value": "x" }),
        json!({}),
        json!("0b5c7a52"),
        json!([1]),
    ] {
        let (talk, notes) = with(bad.clone());
        assert_eq!((talk, notes.len()), (None, 1), "{bad}");
    }
    assert_eq!(with(Value::Null), (None, vec![]));
    assert_eq!(with(id("ses_6a1b")).0.unwrap().value, "ses_6a1b");
    // Spaces and quotes are allowed in a path; the shell gets it quoted.
    assert_eq!(with(path("/x/it's y")).0.unwrap().value, "/x/it's y");
}

#[test]
fn names_lose_their_control_characters() {
    let v = changed(WORK, |s| {
        s["workspaces"][0]["label"] = json!("a\u{7}pi\r\n\t x\u{202e}y\u{1b}");
        s["tabs"][0]["label"] = json!("\u{1b}\u{7}\r\n");
        s["panes"][0]["label"] = json!("n".repeat(5000));
        s["panes"][0]["agent"] = json!("cla\u{1b}ude");
        s["version"] = json!("0.9\u{1b}.5");
    });
    let h = read(&v);
    sound(&h);
    assert_eq!(h.spaces[0].name, "api xy");
    // Nothing is left of it, so it has no name.
    assert_eq!(h.spaces[0].tabs[0].name, None);
    let p = pane(&h, "w1:p1");
    assert_eq!(p.name.as_ref().unwrap().len(), 64);
    assert_eq!(p.agent.as_deref(), Some("claude"));
    assert_eq!(h.version, "0.9.5");
}

#[test]
fn folders_that_are_no_full_path_are_left_out_and_said() {
    let long = format!("/{}", "a".repeat(MAX_PATH));
    for bad in [
        "code/api",
        "~/code",
        "",
        "-rf",
        "/a\nb",
        "/a\u{1b}[2J",
        &long,
    ] {
        let v = changed(WORK, |s| s["panes"][0]["cwd"] = json!(bad));
        let h = read(&v);
        assert_eq!(pane(&h, "w1:p1").folder, None, "{bad:?}");
        assert!(
            h.notes[0].contains("pane w1:p1 is no full path"),
            "{:?}",
            h.notes
        );
        sound(&h);
    }
    let v = changed(WORK, |s| s["panes"][0]["cwd"] = Value::Null);
    let h = read(&v);
    assert_eq!(
        (pane(&h, "w1:p1").folder.as_ref(), h.notes.len()),
        (None, 0)
    );
}

#[test]
fn things_that_belong_to_nothing_are_left_out_and_said() {
    let v = changed(WORK, |s| {
        // Twice the same pane, a pane of an unknown tab, a tab without panes, a workspace without tabs.
        s["panes"][1]["pane_id"] = json!("w1:p1");
        s["panes"][3]["tab_id"] = json!("w7:t7");
        s["workspaces"][3]["workspace_id"] = json!("w8");
        s["workspaces"][2]["workspace_id"] = json!("w1");
    });
    let h = read(&v);
    sound(&h);
    assert_eq!(
        h.notes,
        [
            "pane w1:p1 is there twice; the first one is taken",
            "tab w1:t2 has no panes and was left out",
            "1 pane belongs to no tab and was left out",
            "a workspace without an id of its own was left out",
            "workspace w8 has no tabs and was left out",
            "2 tabs belong to no workspace and were left out",
        ]
    );
}

#[test]
fn a_workspace_without_a_name_is_called_like_its_folder() {
    let v = changed(WORK, |s| {
        for w in s["workspaces"].as_array_mut().unwrap() {
            w["label"] = Value::Null;
        }
        s["panes"][10]["cwd"] = json!("/");
    });
    let names: Vec<String> = read(&v).spaces.into_iter().map(|s| s.name).collect();
    assert_eq!(names, ["api", "shop front", "w3", "api-fix-login"]);
}

/// `n` tabs with `each` panes in one workspace.
fn many(n: usize, each: usize) -> Value {
    let tab = |t: usize| {
        json!({
            "tab_id": format!("w1:t{t}"), "workspace_id": "w1", "number": t + 1, "label": "x",
        })
    };
    let pane = |t: usize, p: usize| {
        json!({
            "pane_id": format!("w1:p{t}-{p}"), "tab_id": format!("w1:t{t}"), "cwd": "/x",
        })
    };
    let panes = (0..n).flat_map(|t| (0..each).map(move |p| pane(t, p)));
    json!({
        "protocol": 22,
        "version": "0.9.5",
        "workspaces": [{ "workspace_id": "w1", "label": "many" }],
        "tabs": (0..n).map(tab).collect::<Vec<_>>(),
        "panes": panes.collect::<Vec<_>>(),
        "layouts": [],
    })
}

#[test]
fn too_many_things_are_refused_and_a_full_tab_is_cut() {
    assert_eq!(read(&many(MAX_ITEMS, 1)).panes().count(), MAX_ITEMS);
    let e = error(&many(MAX_ITEMS + 1, 1));
    assert!(e.contains("more than 2000 tabs"), "{e}");
    let e = error(&many(1, MAX_ITEMS + 1));
    assert!(e.contains("more than 2000 panes"), "{e}");
    let h = read(&many(2, MAX_TAB_PANES + 44));
    sound(&h);
    assert_eq!(h.panes().count(), 2 * MAX_TAB_PANES);
    let cut = "tab w1:t0 has 300 panes; the first 256 are taken";
    assert_eq!(h.notes[0], cut);
    // Hundreds of notes would hide everything else.
    let v = changed(AGENTS, |s| {
        for p in s["panes"].as_array_mut().unwrap() {
            p["cwd"] = json!("relative");
        }
    });
    let h = read(&v);
    assert_eq!(h.notes.len(), MAX_NOTES + 1);
    assert_eq!(h.notes[MAX_NOTES], "and 15 more like these");
}

/// Every split divides the second half of the one before. `turn`: right and down in turn, else always
/// to the right.
fn stairs(n: usize, names: bool, turn: bool, first: f64) -> Value {
    let mut v = many(1, n);
    let (mut x, mut y, mut w, mut h) = (0, 0, 1 << 19, 1 << 19);
    let (mut panes, mut splits) = (Vec::new(), Vec::new());
    for i in 0..n {
        let last = i + 1 == n;
        let across = !turn || i % 2 == 0;
        if !last {
            let way = if i == 0 {
                "root".to_string()
            } else {
                "1".repeat(i)
            };
            splits.push(json!({
                "id": if names { format!("split_{i}_{way}") } else { format!("x{i}") },
                "direction": if across { "right" } else { "down" },
                "ratio": first,
                "rect": { "x": x, "y": y, "width": w, "height": h },
            }));
        }
        let (pw, ph) = match (last, across) {
            (true, _) => (w, h),
            (_, true) => (w / 2, h),
            _ => (w, h / 2),
        };
        panes.push(json!({
            "pane_id": format!("w1:p0-{i}"),
            "rect": { "x": x, "y": y, "width": pw, "height": ph },
        }));
        if !last && across {
            (x, w) = (x + pw, w - pw);
        } else if !last {
            (y, h) = (y + ph, h - ph);
        }
    }
    v["layouts"] = json!([{ "tab_id": "w1:t0", "panes": panes, "splits": splits }]);
    v
}

#[test]
fn deep_layouts_are_read_up_to_a_limit() {
    for names in [true, false] {
        let h = read(&stairs(MAX_DEPTH + 1, names, true, 0.5));
        sound(&h);
        let t = tab(&h, "w1:t0");
        assert!(t.divided, "names: {names}");
        assert_eq!(depth(&t.tree), MAX_DEPTH);
        for n in [MAX_DEPTH + 2, 30, MAX_TAB_PANES] {
            let h = read(&stairs(n, names, true, 0.5));
            sound(&h);
            assert!(!tab(&h, "w1:t0").divided, "{n} deep, names: {names}");
        }
    }
}

/// Many splits in one direction are one split here, whose last shares can become nothing.
#[test]
fn shares_too_small_to_be_shown_are_not_used() {
    for names in [true, false] {
        let h = read(&stairs(12, names, false, 0.5));
        sound(&h);
        let t = tab(&h, "w1:t0");
        assert!(t.divided && depth(&t.tree) == 1, "names: {names}");
        for n in [20, MAX_TAB_PANES] {
            let h = read(&stairs(n, names, false, 0.5));
            sound(&h);
            assert!(!tab(&h, "w1:t0").divided, "{n} panes, names: {names}");
        }
    }
    let h = read(&stairs(4, true, false, 0.99));
    sound(&h);
    assert!(!tab(&h, "w1:t0").divided);
}

#[test]
fn odd_shares_are_put_right() {
    for (odd, first) in [
        (0.0, 1.0),
        (-5.0, 1.0),
        (1.0, 99.0),
        (1e300, 99.0),
        (0.004, 1.0),
    ] {
        let v = changed(WORK, |s| {
            s["layouts"][0]["splits"][0]["ratio"] = json!(odd);
        });
        let h = read(&v);
        sound(&h);
        let Tree::Split { parts, .. } = &tab(&h, "w1:t1").tree else {
            panic!("no split");
        };
        let got = parts[0].0 * 100.0;
        assert!((got - first).abs() < 1e-6, "{odd}: {got}");
    }
}

fn all_places(v: &Value, at: String, out: &mut Vec<String>) {
    let inside: Vec<(String, &Value)> = match v {
        Value::Object(m) => m.iter().map(|(k, v)| (k.clone(), v)).collect(),
        Value::Array(a) => a
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v))
            .collect(),
        _ => Vec::new(),
    };
    for (k, v) in inside {
        all_places(v, format!("{at}/{k}"), out);
    }
    if !at.is_empty() {
        out.push(at);
    }
}

/// Another type at every place, and every place missing: nothing panics, and what is accepted is sound.
#[test]
fn every_field_can_be_anything() {
    let odd = [
        Value::Null,
        json!(true),
        json!(-1),
        json!(1e300),
        json!(u64::MAX),
        json!(""),
        json!("--help"),
        json!("\u{1b}[2J\u{0}"),
        json!([null, 3, "x", {}]),
        json!({ "x": -9, "y": 0, "width": 0, "height": i64::MAX }),
    ];
    let all = value(WORK);
    let mut places = Vec::new();
    all_places(&all, String::new(), &mut places);
    assert!(places.len() > 500, "{}", places.len());
    let check = |v: &Value| {
        if let Ok(h) = Herd::read(v, &mut |_| None) {
            sound(&h);
        }
    };
    for place in &places {
        for o in &odd {
            let mut v = all.clone();
            *v.pointer_mut(place).unwrap() = o.clone();
            check(&v);
        }
        let mut v = all.clone();
        let (parent, key) = place.rsplit_once('/').unwrap();
        match v.pointer_mut(parent).unwrap() {
            Value::Object(m) => {
                m.remove(key);
            }
            Value::Array(a) => {
                a.remove(key.parse().unwrap());
            }
            other => panic!("{place}: {other}"),
        }
        check(&v);
    }
}

/// Values moved to other places of the same snapshot, many times over with a fixed seed.
#[test]
fn shuffled_snapshots_are_sound() {
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut below = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let all = value(WORK)["result"]["snapshot"].clone();
    let mut places = Vec::new();
    all_places(&all, String::new(), &mut places);
    let (mut accepted, rounds) = (0, 3000);
    for _ in 0..rounds {
        let mut v = all.clone();
        for _ in 0..1 + below(4) {
            let from = &places[below(places.len())];
            let to = &places[below(places.len())];
            let x = all.pointer(from).cloned().unwrap();
            if let Some(p) = v.pointer_mut(to) {
                *p = x;
            }
        }
        if let Ok(h) = Herd::read(&v, &mut |_| None) {
            sound(&h);
            accepted += 1;
        }
    }
    // Most of them are still snapshots, else this would test nothing.
    assert!(accepted > rounds / 2, "{accepted}");
}
